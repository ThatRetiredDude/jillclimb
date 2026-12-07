//! ECMA-262 `GetFunctionRealm` without calls, allocation or native recursion.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_await_pair::Handlers;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxyKind};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, RealmId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealmCheck {
    Always,
    IfConstructor,
}

/// Walk bound and proxy targets without recursion. `None` signals a
/// revoked proxy. Array species selection can skip non-constructible
/// proxies, which can never be a foreign intrinsic Array constructor.
pub fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    check: RealmCheck,
) -> Result<Option<RealmId>, Fault<H::Error>>
where
    H: HeapHost,
{
    walk(heap, target, check, None, || {
        budget.charge(host, Resource::Fuel, 1)
    })
}

/// Enqueue and restore use the same callback selection with different
/// work meters. Revocation erases the target's identity, so only the
/// caller at enqueue time can choose the fallback realm.
pub fn job<H, E>(
    heap: &Heap<H>,
    source: ObjectId,
    handler: Option<ObjectId>,
    mut work: impl FnMut() -> Result<(), E>,
) -> Result<Option<RealmId>, E>
where
    H: HeapHost,
    E: From<Fault<H::Error>>,
{
    let Some(handler) = handler else {
        work()?;
        return Ok(Some(heap.realm_of(source)?));
    };
    walk(heap, handler, RealmCheck::Always, Some(source), work)
}

fn walk<H, E>(
    heap: &Heap<H>,
    mut target: ObjectId,
    mut check: RealmCheck,
    mut source: Option<ObjectId>,
    mut work: impl FnMut() -> Result<(), E>,
) -> Result<Option<RealmId>, E>
where
    H: HeapHost,
    E: From<Fault<H::Error>>,
{
    loop {
        work()?;
        // Only a reaction directly issued by this promise can call an
        // internal handler. Bound and proxy hops use ordinary heap access.
        if let Some(promise) = source.take()
            && matches!(
                heap.object_at(target.index())?,
                Some(ObjectKind::Await { .. })
            )
        {
            let pair = Handlers::active(heap, target)?;
            if pair.source != promise {
                return Err(Fault::InvalidState.into());
            }
            return Ok(Some(pair.realm));
        }
        let kind = heap.kind(target)?;
        let next = if let ObjectKind::BoundFunction { target, .. } = kind {
            target
        } else if let ObjectKind::Proxy { kind, slots } = kind {
            if check == RealmCheck::IfConstructor && kind != ProxyKind::Constructor {
                return Ok(Some(heap.realm()));
            }
            check = RealmCheck::Always;
            let Some(slots) = slots else {
                return Ok(None);
            };
            slots.target
        } else {
            return Ok(Some(heap.realm_of(target)?));
        };
        // Neither binding nor proxy creation can refer to a later object.
        if next.index() >= target.index() {
            return Err(Fault::InvalidState.into());
        }
        target = next;
    }
}
