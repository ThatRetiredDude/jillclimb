//! Private elements use the captured class identity and the receiver itself.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::pin::pin;

use bytecode::{ConstantId, Program, Register};
use call::{Arguments, ErrorKind, Source};
use environment::EnvironmentHost;
use functions::Invocation;
use heap::{HeapHost, PrivateElement, PrivateSet};
use lexical::Bindings;
use policy::Fault;
use value::{ObjectId, Value};
use vm_flow::{Input, Step};

pub enum Private {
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
        name: ConstantId,
        receiver: Value,
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let id = bindings.private_operand(program, name)?;
        let Value::Object(object) = receiver else {
            return Ok(Step::Error(ErrorKind::Type));
        };
        let host = bindings.host;
        let budget = &mut *bindings.budget;
        let heap = &mut *bindings.heap;
        Ok(match self {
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
