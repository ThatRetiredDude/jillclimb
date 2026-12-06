//! ECMA-262 `GetFunctionRealm` without calls, allocation or native recursion.
#![no_std]
#![forbid(unsafe_code)]

use heap::{Heap, HeapHost, ObjectKind, ProxyKind};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, RealmId};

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
    mut target: ObjectId,
    mut check: RealmCheck,
) -> Result<Option<RealmId>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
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
            return Err(Fault::InvalidState);
        }
        target = next;
    }
}
