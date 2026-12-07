//! Resumable `LengthOfArrayLike` including getter and object coercion effects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Length(Length),
    /// A pending guest call, throw, or guest error.
    Invoke(CallStep<Resume>),
}

/// A length getter returns to the start of numeric conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Option<jillclimb_primitive::Resume>);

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
    let step = pin!(receiver.get(host, budget, heap, &name)).await?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(resume(host, budget, heap, Resume::getter(), Ok(value))).await
    } else {
        Ok(Step::Invoke(step.map_resume(|()| Resume::getter())))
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
        pin!(jillclimb_primitive::resume(
            host,
            budget,
            heap,
            next,
            Ok(value)
        ))
        .await?
    } else {
        pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            value,
            Hint::Number
        ))
        .await?
    };
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Invoke(step.map_resume(|next| Resume(Some(next)))));
    };
    let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Ok(Step::Length(Length::from_number(number)))
}
