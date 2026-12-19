//! Prepare dynamic code and return control to the guest dispatch loop.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{FunctionId, FunctionKind, Program, Register, ReservedProgram};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_compile_permission::{StringCompilationHost, authorize};
use jillclimb_cursor::{Cursor, FrameReturn};
use jillclimb_dynamic::{Compiled, Entry, EvalScope, FunctionSource, Rejection, Source};
use jillclimb_environment::{
    EnvironmentAccess, EnvironmentArena, EnvironmentId, Environments, ScopeBuffer,
};
use jillclimb_error_object::Diagnostic;
use jillclimb_frames::View;
use jillclimb_functions::Closure;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_lexical::Bindings;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::{CodeId, Pending, PendingId, ProgramHost, Programs};
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_dynamic::{Constructor, DynamicCompiler};

/// The guest context in which dynamic code is created. Top-level scripts
/// are borrowed until the first successful creation needs their identity.
pub enum Caller<'a> {
    Detached,
    Retained(CodeId),
    Script(&'a Program<&'a [u8]>, &'a mut Option<CodeId>),
}

impl Caller<'_> {
    async fn adopt<H>(
        self,
        host: &H,
        programs: &mut Programs<H>,
        mut image: ReservedProgram<'_, H::BytecodeBuffer>,
    ) -> Result<CodeId, Fault<H::Error>>
    where
        H: StringCompilationHost + ProgramHost,
    {
        let (_, memory) = image.access();
        authorize(host, memory).map_err(Fault::widen)?;
        let caller = match self {
            Self::Detached => None,
            Self::Retained(id) => Some(id),
            Self::Script(root, retained) => {
                let id = pin!(programs.retain(host, memory, root)).await?;
                *retained = Some(id);
                authorize(host, memory).map_err(Fault::widen)?;
                Some(id)
            }
        };
        pin!(programs.adopt_from(host, image, caller)).await
    }
}

/// An already evaluated argument and the caller context allowed to enter
/// the script. Indirect eval never inherits lexical or strict mode state.
pub struct Eval {
    argument: Argument,
    destination: Option<Register>,
}

impl Eval {
    pub const fn direct(
        argument: Value,
        destination: Option<Register>,
        caller: &Cursor,
        strict: bool,
    ) -> Self {
        Self {
            destination,
            argument: Argument::Direct(
                argument,
                EvalCaller {
                    lexical: caller.current,
                    variables: caller.variable_scope,
                    strict,
                },
            ),
        }
    }

    pub const fn indirect(argument: Value, destination: Option<Register>) -> Self {
        Self {
            argument: Argument::Indirect(argument),
            destination,
        }
    }

    /// Only an explicit host response requests a global Script. Its
    /// declarations belong to the realm and follow Script semantics.
    pub const fn script(source: StringId, destination: Option<Register>) -> Self {
        Self {
            argument: Argument::Script(source),
            destination,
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
        referrer: Caller<'_>,
    ) -> Result<Outcome, Fault<H::Error>>
    where
        H: DynamicCompiler
            + HeapHost
            + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
            + ProgramHost,
    {
        let destination = self.destination;
        let expected = match self.argument {
            Argument::Script(_) => Entry::Script,
            Argument::Direct(..) | Argument::Indirect(_) => Entry::Eval,
        };
        let (caller, source, original) = match self.input(host, budget, heap, env, programs) {
            Ok(Input::Source(caller, text, original)) => (caller, text, original),
            Ok(Input::Value(value)) => return Ok(Outcome::Value(destination, value)),
            Err(fault) => return Err(fault),
        };
        let private =
            |budget: &mut Budget, name: &str| caller.private(host, budget, heap, env, name);
        let Compiled { mut image, entry } =
            match pin!(source.compile_in(host, budget, private)).await {
                Ok(Ok(compiled)) => compiled,
                Ok(Err(error)) => return Ok(Outcome::CompileError(error, original)),
                Err(fault) => return Err(fault),
            };
        let (code, memory) = image.access();
        let Ok(registers) = usize::try_from(code.layout().registers) else {
            return Err(Fault::Overflow);
        };
        // Both text goals share the compiler interface. Only a host
        // Script request may execute with global declaration semantics.
        if entry != expected {
            return Err(Fault::InvalidState);
        }
        let (id, pc, base, variables) = match entry {
            Entry::Script => match pin!(programs.adopt(host, image)).await {
                Ok(id) => (id, Cursor::script().pc, caller.lexical, caller.variables),
                Err(fault) => return Err(fault),
            },
            Entry::Eval => {
                pin!(env.reserve(host, memory, 1)).await?;
                let base = match env.nest_checked(host, memory, caller.lexical) {
                    Ok(scope) => scope,
                    Err(fault) => return Err(fault),
                };
                let variables = if code.options().strict {
                    base
                } else {
                    caller.variables
                };
                let mut bindings = Bindings {
                    host,
                    budget: memory,
                    heap,
                    env,
                    scope: base,
                };
                let instantiated = pin!(bindings.instantiate_eval(code, variables)).await;
                let pc = match instantiated {
                    Ok(Ok(pc)) => pc,
                    Ok(Err(error)) => {
                        // Instantiation rolled back its declarations. No guest
                        // instruction ran and no closure could capture this scope.
                        env.discard_empty_lexical(host, memory, base)?;
                        drop(image);
                        if let Err(fault) = authorize(host, budget) {
                            return Err(fault.widen());
                        }
                        return Ok(Outcome::Error(error));
                    }
                    Err(fault) => return Err(fault),
                };
                let id = pin!(referrer.adopt(host, programs, image)).await?;
                (id, pc, base, variables)
            }
        };
        if let Err(fault) = authorize(host, budget) {
            return Err(fault.widen());
        }
        programs.link_heap(budget, heap)?;
        let cursor = Cursor {
            pc,
            base,
            current: base,
            variable_scope: variables,
            code: Some(id),
            returns: FrameReturn::Ordinary(destination),
            ..Cursor::script()
        };
        Ok(Outcome::Enter(cursor, registers))
    }

    // Resolve the caller and check the source before building the compiler
    // future. Keep the host error of each lookup out of the poll frame.
    fn input<'s, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &'s Heap<H>,
        env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
        programs: &Programs<H>,
    ) -> Result<Input<'s>, Fault<H::Error>>
    where
        H: StringCompilationHost + HeapHost + ProgramHost,
    {
        budget.check(host)?;
        let caller = if let Argument::Direct(_, caller) = self.argument {
            caller
        } else {
            let global = env.environment(heap.global_scope(heap.realm())?)?;
            EvalCaller {
                lexical: global,
                variables: global,
                strict: false,
            }
        };
        let (source, original) = match self.argument {
            Argument::Script(id) => {
                authorize(host, budget).map_err(Fault::widen)?;
                (Source::Script(heap.string(id)?), id)
            }
            Argument::Direct(Value::String(id), _) | Argument::Indirect(Value::String(id)) => {
                authorize(host, budget).map_err(Fault::widen)?;
                (
                    Source::Eval {
                        units: heap.string(id)?,
                        strict: caller.strict,
                        scope: caller.scope(host, budget, heap, env, programs)?,
                    },
                    id,
                )
            }
            Argument::Direct(value, _) | Argument::Indirect(value) => {
                return Ok(Input::Value(value));
            }
        };
        Ok(Input::Source(caller, source, original))
    }
}

enum Input<'s> {
    Value(Value),
    Source(EvalCaller, Source<'s>, StringId),
}

#[derive(Clone, Copy)]
struct EvalCaller {
    lexical: EnvironmentId,
    variables: EnvironmentId,
    strict: bool,
}

impl EvalCaller {
    /// `EvalDeclarationInstantiation` checks free names against captured
    /// classes before executing any guest instruction. Indirect eval has
    /// a global scope and cannot inherit a private name.
    fn private<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
        spelling: &str,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if env.is_global(self.lexical)? {
            return Ok(false);
        }
        let key = env.resolve_private_by(host, budget, self.lexical, |budget, id| {
            budget.charge(host, Resource::ParseWork, spelling.len())?;
            let mut chars = char::decode_utf16(heap.string(id)?.iter().copied());
            for expected in jillclimb_lexer::identifier_chars(spelling) {
                budget.check(host)?;
                if chars.next() != Some(Ok(expected)) {
                    return Ok(false);
                }
            }
            Ok(chars.next().is_none())
        })?;
        Ok(key.is_some())
    }

    /// Arrow functions and nested eval inherit the nearest this binding.
    /// A module binds this to undefined without an enclosing function.
    fn scope<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
        programs: &Programs<H>,
    ) -> Result<EvalScope, Fault<H::Error>>
    where
        H: HeapHost + ProgramHost,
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
        let meta = programs.linked_function(heap, CodeId(program), FunctionId(function))?;
        if meta.kind == FunctionKind::DerivedClass {
            Ok(EvalScope::DerivedConstructor)
        } else if meta.is_class_initializer() {
            Ok(EvalScope::Initializer)
        } else if meta.kind.is_method() || meta.kind.is_base_class() {
            Ok(EvalScope::Method)
        } else {
            Ok(EvalScope::Function)
        }
    }
}

enum Argument {
    Direct(Value, EvalCaller),
    Indirect(Value),
    Script(StringId),
}

pub enum Outcome {
    Value(Option<Register>, Value),
    /// Stay independent of the guest heap until the caller selects the reporting realm.
    CompileError(Rejection, StringId),
    Error(ErrorKind),
    Enter(Cursor, usize),
}

/// `CreateDynamicFunction` converts parameters from left to right, then
/// the body. The completed primitives live in the native frame's registers
/// while getters and conversion methods run on the guest stack.
pub enum FunctionCall {
    Start(Constructor, ObjectId),
    Resume(Resume, Result<Value, Value>),
}

impl FunctionCall {
    pub async fn advance<H, C>(
        self,
        host: &H,
        frame: View<'_, C>,
        heap: &mut Heap<H>,
        programs: &mut Programs<H>,
        staged: &mut Pending<H>,
        context: (EnvironmentId, Caller<'_>),
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: DynamicCompiler + HeapHost + ProgramHost,
    {
        // Coercion and compilation run on disjoint native stack frames.
        let request = match pin!(self.prepare(
            host,
            frame.budget,
            heap,
            frame.arguments.values(),
            frame.registers
        ))
        .await
        {
            Ok(Preparation::Construct(request)) => request,
            Ok(Preparation::Step(step)) => return Ok(step),
            Err(error) => return Err(error),
        };
        let rejection = match pin!(construct(
            host,
            frame.budget,
            heap,
            programs,
            staged,
            request,
            context
        ))
        .await
        {
            Ok(Ok(step)) => return Ok(step),
            Ok(Err(rejection)) => rejection,
            Err(fault) => return Err(fault),
        };
        let failure = pin!(reject(host, frame.budget, heap, rejection, None)).await?;
        Ok(CallStep::Complete(failure))
    }

    async fn prepare<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        primitives: &'a mut [Value],
    ) -> Result<Preparation<'a>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if args.len() != primitives.len() {
            return Err(Fault::InvalidState);
        }
        let (kind, target, mut index, mut pending) = match self {
            Self::Start(kind, target) => (kind, target, 0, None),
            Self::Resume(Resume(Stage::Prototype(next)), result) => {
                let request = Request::Prototype(next, result);
                return Ok(Preparation::Construct(request));
            }
            Self::Resume(
                Resume(Stage::Argument {
                    kind,
                    target,
                    index,
                    step,
                }),
                result,
            ) => {
                if index >= args.len() {
                    return Err(Fault::InvalidState);
                }
                (kind, target, index, Some((step, result)))
            }
        };
        while let Some(&value) = args.get(index) {
            budget.charge_fuel(host, 1).await?;
            let step = if let Some((next, result)) = pending.take() {
                pin!(jillclimb_text_primitive::resume(
                    host, budget, heap, next, result
                ))
                .await?
            } else {
                pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?
            };
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(Preparation::Step(step.map_resume(|step| {
                    Resume(Stage::Argument {
                        kind,
                        target,
                        index,
                        step,
                    })
                })));
            };
            // Symbols fail before any later argument can have effects.
            if matches!(value, Value::Symbol(_)) {
                return Ok(Preparation::Step(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Type,
                ))));
            }
            *primitives.get_mut(index).ok_or(Fault::InvalidState)? = value;
            index = index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        // HostEnsureCanCompileStrings follows all observable conversions.
        // Only then may the compiler request source or bytecode storage.
        let request = Request::Compile(kind, target, primitives);
        Ok(Preparation::Construct(request))
    }
}

enum Preparation<'a> {
    Construct(Request<'a>),
    Step(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Stage);

#[derive(Clone, Copy, Debug)]
enum Stage {
    Argument {
        kind: Constructor,
        target: ObjectId,
        index: usize,
        step: jillclimb_text_primitive::Resume,
    },
    Prototype(AfterPrototype),
}

#[derive(Clone, Copy, Debug)]
struct AfterPrototype {
    image: PendingId,
    function: FunctionId,
    lookup: jillclimb_constructor_prototype::Lookup,
}

enum Request<'a> {
    Compile(Constructor, ObjectId, &'a [Value]),
    Prototype(AfterPrototype, Result<Value, Value>),
}

/// ECMA-262 §20.2.1.1.1. Create a closure in the global environment
/// without executing the enclosing declaration or binding its name.
async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &mut Programs<H>,
    staged: &mut Pending<H>,
    request: Request<'_>,
    (scope, caller): (EnvironmentId, Caller<'_>),
) -> Result<Result<CallStep<Resume>, Rejection>, Fault<H::Error>>
where
    H: DynamicCompiler + HeapHost + ProgramHost,
{
    let (mut image, function, parent) = match request {
        Request::Compile(kind, target, args) => {
            let default = match kind {
                Constructor::Normal => Intrinsic::FunctionPrototype,
                Constructor::Generator => Intrinsic::GeneratorFunctionPrototype,
                Constructor::Async => Intrinsic::AsyncFunctionPrototype,
                Constructor::AsyncGenerator => Intrinsic::AsyncGeneratorFunctionPrototype,
            };
            let source = match heap.strings() {
                Ok(strings) => FunctionSource {
                    kind,
                    strings,
                    args,
                },
                Err(fault) => return Err(fault),
            };
            let Compiled {
                mut image,
                entry: function,
            } = match pin!(source.compile(host, budget)).await {
                Ok(Ok(compiled)) => compiled,
                Ok(Err(error)) => return Ok(Err(error)),
                Err(fault) => return Err(fault),
            };
            let (_, memory) = image.access();
            let step = pin!(jillclimb_constructor_prototype::begin(
                host, memory, heap, target, default
            ))
            .await;
            match step {
                Err(fault) => return Err(fault),
                Ok(jillclimb_constructor_prototype::Step::Ready(parent)) => {
                    (image, function, parent)
                }
                Ok(jillclimb_constructor_prototype::Step::Invoke(CallStep::Complete(done))) => {
                    authorize(host, memory).map_err(Fault::widen)?;
                    return Ok(Ok(CallStep::Complete(done)));
                }
                Ok(jillclimb_constructor_prototype::Step::Invoke(step)) => {
                    let image = match pin!(staged.push(host, image)).await {
                        Ok(image) => image,
                        Err(fault) => return Err(fault),
                    };
                    if let Err(fault) = authorize(host, budget) {
                        return Err(fault.widen());
                    }
                    return Ok(Ok(step.map_resume(|lookup| {
                        Resume(Stage::Prototype(AfterPrototype {
                            image,
                            function,
                            lookup,
                        }))
                    })));
                }
            }
        }
        Request::Prototype(next, result) => {
            let mut image = staged.pop(host, budget, next.image)?;
            let value = match result {
                Ok(value) => value,
                Err(thrown) => {
                    drop(image);
                    if let Err(fault) = authorize(host, budget) {
                        return Err(fault.widen());
                    }
                    return Ok(Ok(CallStep::Complete(BuiltinStep::Throw(thrown))));
                }
            };
            let (_, memory) = image.access();
            if let Err(fault) = authorize(host, memory) {
                return Err(fault.widen());
            }
            let Some(parent) = next.lookup.finish(host, memory, heap, value)? else {
                return Ok(Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))));
            };
            (image, next.function, parent)
        }
    };
    let (code, memory) = image.access();
    let meta = code.function(function).ok_or(Fault::InvalidState)?;
    let (slots, units) = Closure::capacity(meta.kind);
    let slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
    let units = units
        .checked_add("anonymous".len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, memory, slots, units)).await?;
    let code = pin!(caller.adopt(host, programs, image)).await?;
    programs.link_heap(budget, heap)?;
    let closure = Closure::capture(programs, budget, code, function, scope)?;
    publish(host, budget, heap, closure, parent).map(Ok)
}

/// Publish the reserved function after rechecking the compilation grant.
fn publish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    closure: Closure<'_>,
    parent: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: StringCompilationHost + HeapHost,
{
    let mut batch = heap.batch();
    let name = batch.intern_str(host, budget, "anonymous")?;
    let object = closure.create_reserved(host, budget, &mut batch, Some(name))?;
    if !batch.set_prototype(host, budget, object, Some(parent))? {
        return Err(Fault::InvalidState);
    }
    authorize(host, budget).map_err(Fault::widen)?;
    batch.commit();
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        object,
    ))))
}

/// Compile scratch has been released before reserving an error and its
/// message. A grant revoked during that reservation cannot publish a result.
pub async fn reject<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    rejection: Rejection,
    original: Option<StringId>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + StringCompilationHost,
{
    match rejection {
        Rejection::ArgumentType => Ok(BuiltinStep::Error(ErrorKind::Type)),
        Rejection::Depth => Ok(BuiltinStep::Error(ErrorKind::Range)),
        Rejection::EscapedKeyword { start, length } => {
            let source = original.ok_or(Fault::InvalidState)?;
            let start = usize::try_from(start).map_err(|_| Fault::Overflow)?;
            let length = usize::try_from(length).map_err(|_| Fault::Overflow)?;
            let end = start.checked_add(length).ok_or(Fault::Overflow)?;
            let diagnostic = Diagnostic::Syntax("escape sequence in reserved word '");
            let error =
                pin!(diagnostic.with_slice(host, budget, heap, source, start..end, "'")).await?;
            authorize(host, budget).map_err(Fault::widen)?;
            Ok(BuiltinStep::Throw(Value::Object(error)))
        }
        Rejection::Syntax(None) => Ok(BuiltinStep::Error(ErrorKind::Syntax)),
        Rejection::Syntax(Some(cause)) => {
            let diagnostic = Diagnostic::Syntax(cause.message());
            let error = pin!(diagnostic.create(host, budget, heap)).await?;
            authorize(host, budget).map_err(Fault::widen)?;
            Ok(BuiltinStep::Throw(Value::Object(error)))
        }
    }
}
