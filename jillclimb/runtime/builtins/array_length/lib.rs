//! Resumable `LengthOfArrayLike` including getter and object coercion effects.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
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
pub struct Resume(Phase);

impl Resume {
    /// A proxy may intercept the read before numeric conversion begins.
    pub fn getter<H>(heap: &mut Heap<H>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self(Phase::Getter(heap.suspend_getter(())?)))
    }

    /// Check the owner even if an outer operation propagates a throw directly.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Phase::Getter(next) => next.enter(heap),
            Phase::Convert(next) => next.check_heap(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Getter(PendingGetter<()>),
    Convert(jillclimb_primitive::Resume),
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
    heap.check_payer(budget)?;
    let name = b"length".map(u16::from);
    let step = pin!(receiver.get(host, budget, heap, &name)).await?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(convert(host, budget, heap, None, Ok(value))).await
    } else {
        Ok(Step::Invoke(
            step.try_map_resume(|()| Resume::getter(heap))?,
        ))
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
    resume.check_heap(heap)?;
    heap.check_payer(budget)?;
    let method = match resume.0 {
        Phase::Getter(_) => None,
        Phase::Convert(next) => Some(next),
    };
    pin!(convert(host, budget, heap, method, result)).await
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Option<jillclimb_primitive::Resume>,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    heap.check_value(value)?;
    let step = if let Some(next) = method {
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
        return Ok(Step::Invoke(
            step.map_resume(|next| Resume(Phase::Convert(next))),
        ));
    };
    let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Ok(Step::Length(Length::from_number(number)))
}
