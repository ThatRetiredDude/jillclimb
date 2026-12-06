//! Resumable ECMA-262 `GetPrototypeFromConstructor`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

pub use function_realm::{RealmCheck, get as function_realm};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Ready(ObjectId),
    Invoke(CallStep<()>),
}

/// Read `target.prototype` once. The caller establishes constructability,
/// preserves the original target across the call and propagates any throw.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    default: Intrinsic,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = b"prototype".map(u16::from);
    let step = pin!(proxy_trap::read_named(host, budget, heap, target, &name)).await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Invoke(step));
    };
    let Some(id) = finish(host, budget, heap, target, value, default)? else {
        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Ok(Step::Ready(id))
}

/// Resolve a normal result from the property read. Only a non-object result
/// requires `GetFunctionRealm`. That operation can encounter a proxy revoked
/// by the getter, in which case `None` requests a guest `TypeError`.
pub fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    value: Value,
    default: Intrinsic,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(Value::Object(target))?;
    heap.check_value(value)?;
    if let Value::Object(id) = value {
        return Ok(Some(id));
    }
    let Some(realm) = function_realm(host, budget, heap, target, RealmCheck::Always)? else {
        return Ok(None);
    };
    Ok(Some(heap.intrinsic_in(realm, default)?))
}
