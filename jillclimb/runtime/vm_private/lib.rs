//! Private elements use the captured class identity and the receiver itself.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_bytecode::{
    ConstantId, Function, FunctionId, MethodKind, PrivateMethodKind, Program, Register,
};
use jillclimb_call::{Arguments, ErrorKind, Source};
use jillclimb_cursor::Cursor;
use jillclimb_environment::{EnvironmentAccess, EnvironmentArena, EnvironmentId, ScopeBuffer};
use jillclimb_functions::{Closure, Invocation};
use jillclimb_heap::{
    Heap, HeapHost, ObjectKind, PrivateBinding, PrivateDeclaration, PrivateElement,
    PrivateFunctions, PrivateSet,
};
use jillclimb_lexical::Bindings;
use jillclimb_method::Definition;
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::{ObjectId, PrivateId, StringId, Value};
use jillclimb_vm_flow::{Input, Step};

pub enum Private {
    Define(FunctionId, PrivateMethodKind),
    Add(Value),
    Get(Register),
    Set(Value),
    Has(Register),
}

impl Private {
    pub async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        context: &Cursor,
        name: ConstantId,
        receiver: Value,
        programs: &Programs<H>,
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
        B: AsRef<[u8]>,
    {
        let id = bindings.private_operand(program, name)?;
        let Value::Object(object) = receiver else {
            if matches!(self, Self::Define(..)) {
                return Err(Fault::InvalidState);
            }
            return Ok(Step::Error(ErrorKind::Type));
        };
        let host = bindings.host;
        let budget = &mut *bindings.budget;
        let heap = &mut *bindings.heap;
        Ok(match self {
            Self::Define(function, kind) => {
                let class = Class::declaring(heap, bindings.env, object, id)?;
                if Some(class.code) != context.code || class.scope != context.current {
                    return Err(Fault::InvalidState);
                }
                let program = programs.invocation(budget, heap, class.code)?;
                class
                    .method(&program, function, kind.method_kind())
                    .ok_or(Fault::InvalidState)?;
                let closure =
                    Closure::capture(programs, budget, class.code, function, class.scope)?;
                let definition = Definition::Private {
                    class: object,
                    id,
                    spelling: class.spelling,
                    kind,
                };
                if pin!(definition.install(host, budget, heap, closure)).await? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Add(value) => {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                if heap.add_private_field(host, budget, object, id, value)? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Get(dst) => match heap.private(host, budget, object, id)? {
                Some(PrivateElement::Field(value)) => Step::Write(dst, value),
                Some(PrivateElement::Functions(f)) => match f {
                    PrivateFunctions::Single(PrivateDeclaration::Method(id)) => {
                        Step::Write(dst, Value::Object(id))
                    }
                    PrivateFunctions::Single(PrivateDeclaration::Get(id)) => {
                        accessor(id, receiver, Arguments::None, Some(dst))
                    }
                    PrivateFunctions::Single(PrivateDeclaration::Set(_)) => {
                        Step::Error(ErrorKind::Type)
                    }
                    PrivateFunctions::Pair(pair) => {
                        accessor(pair.getter(), receiver, Arguments::None, Some(dst))
                    }
                },
                None => Step::Error(ErrorKind::Type),
            },
            Self::Set(value) => match heap.set_private(host, budget, object, id, value)? {
                PrivateSet::Written => Step::Next,
                PrivateSet::Reject => Step::Error(ErrorKind::Type),
                PrivateSet::Setter(setter) => {
                    accessor(setter, receiver, Arguments::One(value), None)
                }
            },
            Self::Has(dst) => {
                let found = heap.private(host, budget, object, id)?.is_some();
                Step::Write(dst, Value::Boolean(found))
            }
        })
    }
}

struct Class {
    code: CodeId,
    constructor: FunctionId,
    scope: EnvironmentId,
    spelling: StringId,
}

impl Class {
    fn declaring<H>(
        heap: &Heap<H>,
        env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
        class: ObjectId,
        id: PrivateId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (scope, spelling) = env.check_private(id)?;
        let ObjectKind::Function {
            program,
            function,
            environment,
            home: Some(_),
        } = heap.kind(class)?
        else {
            return Err(Fault::InvalidState);
        };
        if environment != scope.index() {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            code: CodeId(program),
            constructor: FunctionId(function),
            scope,
            spelling,
        })
    }

    fn method<B>(&self, program: &Program<B>, id: FunctionId, kind: MethodKind) -> Option<Function>
    where
        B: AsRef<[u8]>,
    {
        let meta = program.function(id)?;
        if !program.function(self.constructor)?.kind.is_class()
            || !jillclimb_bytecode::accepts_private_method(kind, meta)
        {
            return None;
        }
        Some(meta)
    }
}

/// The provisional heap verifies the home, code and capture of each
/// closure and the complete group of earlier definitions behind each
/// installed brand. Check external identities and code roles before use.
pub fn check_binding<H>(
    binding: PrivateBinding,
    heap: &Heap<H>,
    env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    programs: &Programs<H>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    let (class, element) = match binding {
        PrivateBinding::Field(name) | PrivateBinding::Instance(name) => {
            env.check_private(name)?;
            return Ok(());
        }
        PrivateBinding::Method {
            name,
            class,
            element,
            ..
        } => (Class::declaring(heap, env, class, name)?, element),
    };
    let code = programs.borrowed(class.code)?;
    let check = |id, role| {
        let ObjectKind::Function { function, .. } = heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        class
            .method(&code, FunctionId(function), role)
            .ok_or(Fault::InvalidState)?;
        Ok(())
    };
    match element {
        PrivateFunctions::Single(PrivateDeclaration::Method(id)) => {
            check(id, MethodKind::ClassMethod)
        }
        PrivateFunctions::Single(PrivateDeclaration::Get(id)) => check(id, MethodKind::ClassGetter),
        PrivateFunctions::Single(PrivateDeclaration::Set(id)) => check(id, MethodKind::ClassSetter),
        PrivateFunctions::Pair(pair) => {
            check(pair.getter(), MethodKind::ClassGetter)?;
            check(pair.setter(), MethodKind::ClassSetter)
        }
    }
}

/// An accessor is an ordinary guest call. Only a getter uses the return
/// value. Both kinds propagate exceptions to the invoking instruction.
const fn accessor(
    callee: ObjectId,
    receiver: Value,
    args: Arguments,
    destination: Option<Register>,
) -> Step<Infallible> {
    let call = Invocation {
        callee,
        receiver,
        new_target: None,
        destination,
    };
    Step::Call(call, Input::Native(Source::Values(args)))
}
