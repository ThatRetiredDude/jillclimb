//! ECMAScript Proxy [[Call]] and [[Construct]] on explicit guest frames.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::Method;
use jillclimb_value::Value;

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Keep the original target and handler through trap lookup even if its
/// getter revokes the proxy. After invocation only the result is needed.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Option<ProxySlots>);

impl Resume {
    /// Once the trap is resolved, [[Call]] returns its completion unchanged.
    /// [[Construct]] must still check the returned object.
    pub const fn forwards(&self) -> bool {
        self.0.is_none()
    }
}

/// The VM checks callability and constructor eligibility before dispatch.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: Option<ProxySlots>,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Some(slots) = slots else {
        return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
    };
    let method = if call.new_target.is_some() {
        ReflectMethod::Construct
    } else {
        ReflectMethod::Apply
    };
    let step = pin!(jillclimb_proxy_trap::lookup(
        host, budget, heap, slots, method
    ))
    .await?;
    let next = Resume(Some(slots));
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(resume(host, budget, heap, next, call, Ok(value))).await
    } else {
        Ok(step.map_resume(|()| next))
    }
}

/// A missing trap forwards the original arguments and new target. A
/// callable trap receives a fresh array only after lookup has succeeded.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let Some(slots) = next.0 else {
        if call.new_target.is_some() && !matches!(value, Value::Object(_)) {
            return Ok(TYPE_ERROR);
        }
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    };
    let callee = match jillclimb_proxy_trap::method(heap, value)? {
        Method::Invalid => return Ok(TYPE_ERROR),
        Method::Absent => {
            return Ok(CallStep::Forward {
                callee: slots.target,
                receiver: call.receiver,
                new_target: call.new_target,
                args: Source::Skip(0),
                resume: Resume(None),
            });
        }
        Method::Trap(callee) => callee,
    };
    let array =
        Value::Object(pin!(jillclimb_functions::rest(host, budget, heap, call.args, 0)).await?);
    let target = Value::Object(slots.target);
    let args = if let Some(id) = call.new_target {
        [target, array, Value::Object(id)]
    } else {
        [target, call.receiver, array]
    };
    Ok(CallStep::Call {
        callee,
        receiver: Value::Object(slots.handler),
        args: Arguments::Three(args),
        resume: Resume(None),
    })
}
