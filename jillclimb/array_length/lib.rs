//! Resumable `LengthOfArrayLike` including getter and object coercion effects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use length::Length;
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Length(Length),
    /// A pending guest call, throw, or guest error.
    Invoke(CallStep<Resume>),
}

/// A length getter returns to the start of numeric conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Option<primitive::Resume>);

impl Resume {
    /// Convert the result of an external [[Get]] of the length,
    /// including a read intercepted by a proxy.
    pub const fn getter() -> Self {
        Self(None)
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(of(host, budget, heap, &mut Receiver::from(object))).await
}

/// Read the length of a list whose boxed identity may become observable.
pub async fn of<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: &mut Receiver,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = b"length".map(u16::from);
    let got = pin!(receiver.lookup(host, budget, heap, &name)).await?;
    match got.unwrap_or(Get::Value(Value::Undefined)) {
        Get::Getter(callee) => Ok(Step::Invoke(CallStep::Call {
            callee,
            receiver: receiver.value(),
            args: Arguments::None,
            resume: Resume::getter(),
        })),
        Get::Value(value) => pin!(resume(host, budget, heap, Resume::getter(), Ok(value))).await,
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    heap.check_value(value)?;
    let step = if let Some(next) = resume.0 {
        pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?
    } else {
        pin!(primitive::begin(host, budget, heap, value, Hint::Number)).await?
    };
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Invoke(step.map_resume(|next| Resume(Some(next)))));
    };
    let Some(number) = coerce::to_number(host, budget, heap, value)? else {
        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Ok(Step::Length(Length::from_number(number)))
}
