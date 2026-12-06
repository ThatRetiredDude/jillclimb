//! Private elements use the captured class identity and the receiver itself.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::pin::pin;

use bytecode::{ConstantId, FunctionId, PrivateMethodKind, Program, Register};
use call::{Arguments, ErrorKind, Source};
use cursor::Cursor;
use environment::EnvironmentHost;
use functions::{Closure, Invocation};
use heap::{HeapHost, ObjectKind, PrivateElement, PrivateSet};
use lexical::Bindings;
use method::Definition;
use policy::Fault;
use value::{ObjectId, Value};
use vm_flow::{Input, Step};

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
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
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
                let code = context.code.ok_or(Fault::InvalidState)?;
                let (owner, spelling) = bindings.env.check_private(id)?;
                let ObjectKind::Function {
                    program: retained,
                    environment,
                    function: class,
                    home: Some(_),
                } = heap.kind(object)?
                else {
                    return Err(Fault::InvalidState);
                };
                let constructor = program
                    .function(FunctionId(class))
                    .ok_or(Fault::InvalidState)?;
                if !constructor.kind.is_class()
                    || retained != code.0
                    || owner != context.current
                    || environment != owner.index()
                {
                    return Err(Fault::InvalidState);
                }
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let closure = Closure {
                    code,
                    function,
                    environment: owner,
                };
                let definition = Definition::Private {
                    class: object,
                    id,
                    spelling,
                    kind,
                };
                if pin!(definition.install(host, budget, heap, closure, meta)).await? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Add(value) => {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let field = PrivateElement::Field(value);
                if heap.add_private(host, budget, object, id, field)? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Get(dst) => match heap.private(host, budget, object, id)? {
                Some(PrivateElement::Field(value)) => Step::Write(dst, value),
                Some(PrivateElement::Method(method)) => Step::Write(dst, Value::Object(method)),
                Some(PrivateElement::Accessor { get: Some(get), .. }) => {
                    accessor(get, receiver, Arguments::None, Some(dst))
                }
                None | Some(PrivateElement::Accessor { get: None, .. }) => {
                    Step::Error(ErrorKind::Type)
                }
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
