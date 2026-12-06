//! Prepare dynamic code and return control to the guest dispatch loop.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{FunctionId, FunctionKind, Register};
use call::{BuiltinStep, CallStep, ErrorKind};
use cursor::Cursor;
use dynamic::{Compiled, Entry, EvalScope, Source};
use environment::{EnvironmentHost, EnvironmentId, Environments};
use functions::Closure;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use lexical::Bindings;
use policy::{Budget, Fault, Resource};
use programs::{CodeId, ProgramHost, Programs};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, Value};

pub use dynamic::{Constructor, DynamicHost, check};

/// An already evaluated argument and the caller context allowed to enter
/// the script. Indirect eval never inherits lexical or strict mode state.
pub struct Eval {
    argument: Value,
    destination: Option<Register>,
    lexical: EnvironmentId,
    variables: EnvironmentId,
    strict: bool,
}

impl Eval {
    pub const fn direct(
        argument: Value,
        destination: Option<Register>,
        caller: &Cursor,
        strict: bool,
    ) -> Self {
        Self {
            argument,
            destination,
            lexical: caller.current,
            variables: caller.variable_scope,
            strict,
        }
    }

    pub const fn indirect(argument: Value, destination: Option<Register>) -> Self {
        Self {
            argument,
            destination,
            lexical: EnvironmentId::GLOBAL,
            variables: EnvironmentId::GLOBAL,
            strict: false,
        }
    }

    /// ECMA-262 §19.2.1.1. Lexicals always get a fresh environment.
    /// Strict eval also creates its variables there.
    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        programs: &mut Programs<H>,
    ) -> Result<Outcome, Fault<H::Error>>
    where
        H: DynamicHost + HeapHost + EnvironmentHost + ProgramHost,
    {
        budget.check(host)?;
        let Value::String(id) = self.argument else {
            return Ok(Outcome::Value(self.destination, self.argument));
        };
        check(host, budget)?;
        let scope = self.scope(host, budget, heap, env, programs)?;
        let source = Source::Eval {
            units: heap.string(id)?,
            strict: self.strict,
            scope,
        };
        let Compiled {
            code,
            mut memory,
            entry,
        } = match pin!(source.compile(host, budget)).await? {
            Ok(compiled) => compiled,
            Err(error) => return Ok(Outcome::Error(error)),
        };
        if entry != Entry::Eval {
            return Err(Fault::InvalidState);
        }
        let registers = usize::try_from(code.layout().registers).map_err(|_| Fault::Overflow)?;
        pin!(env.reserve(host, &mut memory, 1)).await?;
        let base = env.nest_checked(host, &mut memory, self.lexical)?;
        let variables = if code.options().strict {
            base
        } else {
            self.variables
        };
        let mut bindings = Bindings {
            host,
            budget: &mut memory,
            heap,
            env,
            scope: base,
        };
        let instantiated = pin!(bindings.instantiate_eval(&code, variables)).await?;
        let pc = match instantiated {
            Ok(pc) => pc,
            Err(error) => {
                // Instantiation rolled back its declarations. No guest
                // instruction ran and no closure could capture this scope.
                env.discard_empty_lexical(host, &mut memory, base)?;
                drop(code);
                check(host, &mut memory)?;
                return Ok(Outcome::Error(error));
            }
        };
        let id = pin!(programs.adopt(host, code, memory)).await?;
        check(host, budget)?;
        let cursor = Cursor {
            pc,
            base,
            current: base,
            variable_scope: variables,
            code: Some(id),
            destination: self.destination,
            ..Cursor::script()
        };
        Ok(Outcome::Enter(cursor, registers))
    }

    /// Arrow functions and nested eval inherit the nearest this binding.
    /// A module binds this to undefined without an enclosing function.
    fn scope<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
        programs: &Programs<H>,
    ) -> Result<EvalScope, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost + ProgramHost,
    {
        let binding = env.this(host, budget, self.lexical)?;
        let Some(callee) = binding.and_then(|binding| binding.callee) else {
            return Ok(EvalScope::Global);
        };
        let ObjectKind::Function {
            program, function, ..
        } = heap.kind(callee)?
        else {
            return Err(Fault::InvalidState);
        };
        let code = programs.get(CodeId(program)).ok_or(Fault::InvalidState)?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(Fault::InvalidState)?;
        // TODO(anp) Distinguish derived constructors when bytecode can
        // represent their function kind.
        if meta.kind == FunctionKind::Initializer {
            Ok(EvalScope::Initializer)
        } else if meta.kind.is_method() || meta.kind == FunctionKind::Class {
            Ok(EvalScope::Method)
        } else {
            Ok(EvalScope::Function)
        }
    }
}

pub enum Outcome {
    Value(Option<Register>, Value),
    Error(ErrorKind),
    Enter(Cursor, usize),
}

/// `CreateDynamicFunction` converts parameters from left to right, then
/// the body. The completed primitives live in the native frame's registers
/// while getters and conversion methods run on the guest stack.
pub enum FunctionCall {
    Start(Constructor, ObjectId),
    Resume(Conversion, Result<Value, Value>),
}

impl FunctionCall {
    pub async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        programs: &mut Programs<H>,
        args: &[Value],
        primitives: &mut [Value],
    ) -> Result<CallStep<Conversion>, Fault<H::Error>>
    where
        H: DynamicHost + HeapHost + ProgramHost,
    {
        if args.len() != primitives.len() {
            return Err(Fault::InvalidState);
        }
        let (kind, target, mut index, mut pending) = match self {
            Self::Start(kind, target) => (kind, target, 0, None),
            Self::Resume(next, result) => {
                if next.index >= args.len() {
                    return Err(Fault::InvalidState);
                }
                (
                    next.kind,
                    next.target,
                    next.index,
                    Some((next.step, result)),
                )
            }
        };
        while let Some(&value) = args.get(index) {
            budget.charge(host, Resource::Fuel, 1)?;
            let step = if let Some((next, result)) = pending.take() {
                pin!(text_primitive::resume(host, budget, heap, next, result)).await?
            } else {
                pin!(text_primitive::begin(host, budget, heap, value)).await?
            };
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|step| Conversion {
                    kind,
                    target,
                    index,
                    step,
                }));
            };
            // Symbols fail before any later argument can have effects.
            if matches!(value, Value::Symbol(_)) {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
            }
            *primitives.get_mut(index).ok_or(Fault::InvalidState)? = value;
            index = index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        // HostEnsureCanCompileStrings follows all observable conversions.
        // Only then may the compiler request source or bytecode storage.
        let done = pin!(construct(
            host, budget, heap, programs, kind, target, primitives
        ))
        .await?;
        Ok(CallStep::Complete(done))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Conversion {
    kind: Constructor,
    target: ObjectId,
    index: usize,
    step: text_primitive::Resume,
}

/// ECMA-262 §20.2.1.1.1. Create a closure in the global environment
/// without executing the enclosing declaration or binding its name.
async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &mut Programs<H>,
    kind: Constructor,
    target: ObjectId,
    args: &[Value],
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: DynamicHost + HeapHost + ProgramHost,
{
    let default = match kind {
        Constructor::Normal => Intrinsic::FunctionPrototype,
        Constructor::Generator => Intrinsic::GeneratorFunctionPrototype,
        // TODO(anp) Install AsyncFunction and AsyncGeneratorFunction intrinsic roots.
        Constructor::Async | Constructor::AsyncGenerator => return Err(Fault::Unsupported),
    };
    let source = Source::Function {
        kind,
        strings: heap.strings()?,
        args,
    };
    let Compiled {
        code,
        mut memory,
        entry,
    } = match pin!(source.compile(host, budget)).await? {
        Ok(compiled) => compiled,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    let Entry::Function(function) = entry else {
        return Err(Fault::InvalidState);
    };
    let meta = code.function(function).ok_or(Fault::InvalidState)?;
    let parent = get_prototype_from_constructor(host, &mut memory, heap, target, default)?;
    let (slots, units) = Closure::capacity(meta)?;
    let slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
    let units = units
        .checked_add("anonymous".len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, &mut memory, slots, units)).await?;
    let code = pin!(programs.adopt(host, code, memory)).await?;
    let closure = Closure {
        code,
        function,
        environment: EnvironmentId::GLOBAL,
    };
    let mut batch = heap.batch();
    let name = batch.intern_str(host, budget, "anonymous")?;
    let object = closure.create_reserved(host, budget, &mut batch, meta, Some(name))?;
    if !batch.set_prototype(host, budget, object, Some(parent))? {
        return Err(Fault::InvalidState);
    }
    check(host, budget)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}
