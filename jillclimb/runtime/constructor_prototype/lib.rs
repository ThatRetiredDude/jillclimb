//! Resumable ECMA-262 `GetPrototypeFromConstructor`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_function_realm::{RealmCheck, get as function_realm};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Ready(ObjectId),
    Invoke(CallStep<Lookup>),
}

/// Only a pending read can select the constructor and fallback. A getter
/// may revoke that constructor before returning a non-object result.
#[derive(Clone, Copy, Debug)]
pub struct Lookup(PendingGetter<(ObjectId, Intrinsic)>);

impl Lookup {
    /// Validate a thrown reply too, before charging for a continuation.
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.enter(heap).map(|_| ())
    }

    pub fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Option<ObjectId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(self
            .finish_with_target(host, budget, heap, value)?
            .map(|selection| selection.prototype))
    }

    /// A base constructor needs the same new target to initialize its frame.
    pub fn finish_with_target<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Option<Selection>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (target, default) = self.0.enter(heap)?;
        heap.check_payer(budget)?;
        Ok(resolve(host, budget, heap, target, value, default)?
            .map(|prototype| Selection { target, prototype }))
    }
}

pub struct Selection {
    pub target: ObjectId,
    pub prototype: ObjectId,
}

/// Read `target.prototype` once. The caller establishes constructability
/// and propagates any throw.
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
    heap.check_payer(budget)?;
    let name = b"prototype".map(u16::from);
    let step = pin!(jillclimb_proxy_trap::read_named(
        host, budget, heap, target, &name
    ))
    .await?;
    let value = match step {
        CallStep::Complete(BuiltinStep::Return(value)) => value,
        CallStep::Complete(done) => return Ok(Step::Invoke(CallStep::Complete(done))),
        CallStep::Call { .. } | CallStep::Forward { .. } => {
            let lookup = Lookup(heap.suspend_getter((target, default))?);
            return Ok(Step::Invoke(step.map_resume(|()| lookup)));
        }
    };
    let Some(id) = resolve(host, budget, heap, target, value, default)? else {
        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Ok(Step::Ready(id))
}

/// Resolve a normal result from the property read. Only a non-object result
/// requires `GetFunctionRealm`. That operation can encounter a proxy revoked
/// by the getter, in which case `None` requests a guest `TypeError`.
fn resolve<H>(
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
