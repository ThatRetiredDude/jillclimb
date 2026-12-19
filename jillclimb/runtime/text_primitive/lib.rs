//! Resolve guest calls before a string or property-key conversion.
//! Keep symbols and inline spellings intact so the caller can distinguish
//! a symbol key or stage a new string together with its destination.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{BigIntMethod, Builtin, Intrinsic};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Phase::Convert(next) => next.check_heap(heap),
            Phase::Integer(formatter) => formatter.enter(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Convert(jillclimb_primitive::Resume),
    Integer(PendingGetter<()>),
}

/// The normal result is suitable for `jillclimb_coerce::Text`, `to_string` or
/// `to_property_key`. Only objects require observable coercion. The VM
/// validates integer handles against its separate store before use.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_primitive::begin(
        host,
        budget,
        heap,
        value,
        Hint::String
    ))
    .await?;
    converted(host, budget, heap, step)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    resume.check_heap(heap)?;
    heap.check_payer(budget)?;
    budget.check(host)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    match resume.0 {
        Phase::Convert(next) => {
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, next, result
            ))
            .await?;
            converted(host, budget, heap, step)
        }
        Phase::Integer(_) => {
            budget.charge_fuel(host, 1).await?;
            match result {
                Ok(value @ Value::String(_)) => Ok(Complete(Return(value))),
                Err(thrown) => Ok(Complete(Throw(thrown))),
                Ok(_) => Err(Fault::InvalidState),
            }
        }
    }
}

fn converted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    step: CallStep<jillclimb_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Complete(Return(value @ Value::BigInt(id))) = step
        && id.index() != 0
    {
        heap.check_payer(budget)?;
        // This root retains the original native function. Never consult
        // the guest-writable property on BigInt.prototype.
        let callee = heap.intrinsic(Intrinsic::BigIntToString)?;
        if !matches!(
            heap.kind(callee)?,
            ObjectKind::Builtin(Builtin::BigInt(BigIntMethod::ToString))
        ) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        return Ok(CallStep::Call {
            callee,
            receiver: value,
            args: Arguments::None,
            resume: Resume(Phase::Integer(heap.suspend_getter(())?)),
        });
    }
    Ok(step.map_resume(|next| Resume(Phase::Convert(next))))
}
