//! ECMAScript Proxy [[Call]] and [[Construct]] on explicit guest frames.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, ProxyKind, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::Method;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Keep the original target and handler through trap lookup even if its
/// getter revokes the proxy. After invocation only the result is needed.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    origin: PendingGetter<usize>,
    phase: Phase,
}

impl Resume {
    /// Once the trap is resolved, [[Call]] returns its completion unchanged.
    /// [[Construct]] must still check the returned object.
    pub const fn forwards(&self) -> bool {
        matches!(self.phase, Phase::Return)
    }
}

/// Construction cannot be tail-forwarded even when the trap itself is
/// invoked as a plain function. Keep its result obligation through lookup.
#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup {
        slots: ProxySlots,
        receiver: Value,
        new_target: Option<ObjectId>,
    },
    Return,
    Constructed,
}

/// The VM checks callability and constructor eligibility before dispatch.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    proxy: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let ObjectKind::Proxy { slots, kind } = heap.kind(proxy)? else {
        return Err(Fault::InvalidState);
    };
    if kind == ProxyKind::Object || (call.new_target.is_some() && kind != ProxyKind::Constructor) {
        return Err(Fault::InvalidState);
    }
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
    let next = Resume {
        origin: heap.suspend_getter(call.args.len())?,
        phase: Phase::Lookup {
            slots,
            receiver: call.receiver,
            new_target: call.new_target,
        },
    };
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(resume(host, budget, heap, next, call.args, Ok(value))).await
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
    args: &[Value],
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    // The VM keeps the variadic arguments in the original native frame.
    // Refuse a different extent before forwarding or creating a trap array.
    if next.origin.enter(heap)? != args.len() {
        return Err(Fault::InvalidState);
    }
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let (slots, receiver, new_target) = match next.phase {
        Phase::Return => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
        Phase::Constructed => {
            if !matches!(value, Value::Object(_)) {
                return Ok(TYPE_ERROR);
            }
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        Phase::Lookup {
            slots,
            receiver,
            new_target,
        } => (slots, receiver, new_target),
    };
    let resume = Resume {
        origin: next.origin,
        phase: if new_target.is_some() {
            Phase::Constructed
        } else {
            Phase::Return
        },
    };
    let callee = match jillclimb_proxy_trap::method(heap, value)? {
        Method::Invalid => return Ok(TYPE_ERROR),
        Method::Absent => {
            return Ok(CallStep::Forward {
                callee: slots.target,
                receiver,
                new_target,
                args: Source::Skip(0),
                resume,
            });
        }
        Method::Trap(callee) => callee,
    };
    let array = Value::Object(pin!(jillclimb_functions::rest(host, budget, heap, args, 0)).await?);
    let target = Value::Object(slots.target);
    let args = if let Some(id) = new_target {
        [target, array, Value::Object(id)]
    } else {
        [target, receiver, array]
    };
    Ok(CallStep::Call {
        callee,
        receiver: Value::Object(slots.handler),
        args: Arguments::Three(args),
        resume,
    })
}
