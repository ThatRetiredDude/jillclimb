//! ECMA-262 Boolean constructor and prototype methods.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{BooleanMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

/// Boolean data computed before looking up the new target's prototype.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<(jillclimb_constructor_prototype::Lookup, bool)>);

async fn construct<H>(
    boolean: bool,
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let object = heap.create_object(host, budget, ObjectKind::Boolean(boolean), Some(prototype))?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        object,
    ))))
}

/// Direct entry for callers without a guest callback stack.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: BooleanMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    match pin!(begin(host, budget, heap, method, call)).await? {
        CallStep::Complete(step) => Ok(step),
        CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
    }
}

/// Start a Boolean operation, requesting a guest frame for a prototype getter.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: BooleanMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    match method {
        BooleanMethod::Constructor => {
            let boolean = jillclimb_coerce::to_boolean(heap, call.arg(0))?;
            let Some(target) = call.new_target else {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
                    boolean,
                ))));
            };
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::BooleanPrototype,
            ))
            .await?;
            match step {
                Step::Ready(id) => pin!(construct(boolean, host, budget, heap, id)).await,
                Step::Invoke(step) => {
                    step.try_map_resume(|lookup| heap.suspend_getter((lookup, boolean)).map(Resume))
                }
            }
        }
        BooleanMethod::ValueOf | BooleanMethod::ToString => {
            if call.new_target.is_some() {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
            }
            let boolean = if let Value::Boolean(boolean) = call.receiver {
                boolean
            } else if let Value::Object(id) = call.receiver
                && let ObjectKind::Boolean(boolean) = heap.kind(id)?
            {
                boolean
            } else {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
            };
            let value = Value::Boolean(boolean);
            if method == BooleanMethod::ValueOf {
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            }
            let text = pin!(jillclimb_coerce::to_string(host, budget, heap, value))
                .await?
                .ok_or(Fault::InvalidState)?;
            Ok(CallStep::Complete(BuiltinStep::Return(Value::String(text))))
        }
    }
}

/// Only a normal return creates a wrapper. Primitive prototype values
/// require a live constructor realm after the property read.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (lookup, boolean) = next.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    match result {
        Ok(value) => {
            let Some(id) = lookup.finish(host, budget, heap, value)? else {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
            };
            pin!(construct(boolean, host, budget, heap, id)).await
        }
        Err(thrown) => {
            heap.check_value(thrown)?;
            Ok(CallStep::Complete(BuiltinStep::Throw(thrown)))
        }
    }
}
