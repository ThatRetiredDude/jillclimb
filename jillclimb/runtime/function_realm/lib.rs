//! ECMA-262 `GetFunctionRealm` without calls, allocation or native recursion.
#![no_std]

use core::ops::ControlFlow;

use jillclimb_await_pair::Handlers;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxyKind};
use jillclimb_jobs::RealmTarget;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, RealmId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealmCheck {
    Always,
    IfConstructor,
}

struct Chain {
    target: ObjectId,
    check: RealmCheck,
    source: Option<ObjectId>,
}

impl Chain {
    const fn job(source: ObjectId, target: ObjectId) -> Self {
        Self {
            target,
            check: RealmCheck::Always,
            source: Some(source),
        }
    }

    fn step<H>(&mut self, heap: &Heap<H>) -> Result<ControlFlow<Option<RealmId>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = self.target;
        // Only a reaction directly issued by this promise can call an
        // internal handler. Bound and proxy hops use ordinary heap access.
        if let Some(promise) = self.source.take()
            && matches!(
                heap.object_at(target.index())?,
                Some(ObjectKind::Await { .. })
            )
        {
            let pair = Handlers::active(heap, target)?;
            if pair.source != promise {
                return Err(Fault::InvalidState);
            }
            return Ok(ControlFlow::Break(Some(pair.realm)));
        }
        let kind = heap.kind(target)?;
        let next = if let ObjectKind::BoundFunction { target, .. } = kind {
            target
        } else if let ObjectKind::Proxy { kind, slots } = kind {
            if self.check == RealmCheck::IfConstructor && kind != ProxyKind::Constructor {
                return Ok(ControlFlow::Break(Some(heap.realm())));
            }
            self.check = RealmCheck::Always;
            let Some(slots) = slots else {
                return Ok(ControlFlow::Break(None));
            };
            slots.target
        } else {
            return Ok(ControlFlow::Break(Some(heap.realm_of(target)?)));
        };
        // Neither binding nor proxy creation can refer to a later object.
        if next.index() >= target.index() {
            return Err(Fault::InvalidState);
        }

        self.target = next;
        Ok(ControlFlow::Continue(()))
    }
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
    let mut chain = Chain {
        target,
        check,
        source: None,
    };
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        if let ControlFlow::Break(realm) = chain.step(heap)? {
            return Ok(realm);
        }
    }
}

/// A realm-sensitive host operation can wait at each proxy or bound target.
pub async fn get_funded<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
) -> Result<Option<RealmId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let chain = Chain {
        target,
        check: RealmCheck::Always,
        source: None,
    };
    walk(host, budget, heap, chain).await
}

/// Enqueue and restore use the same callback selection. Restore polls
/// cancellation. Revocation erases the target's identity, so only the
/// caller at enqueue time can choose the fallback realm.
pub fn job<H, E>(
    heap: &Heap<H>,
    target: RealmTarget,
    mut work: impl FnMut() -> Result<(), E>,
) -> Result<Option<RealmId>, E>
where
    H: HeapHost,
    E: From<Fault<H::Error>>,
{
    let mut chain = match target {
        RealmTarget::Handler { source, function } => Chain::job(source, function),
        RealmTarget::Direct(owner) => {
            work()?;
            return Ok(Some(heap.realm_of(owner)?));
        }
    };
    loop {
        work()?;
        if let ControlFlow::Break(realm) = chain.step(heap)? {
            return Ok(realm);
        }
    }
}

/// Resolve a callback without replaying any target hops after a refill.
pub async fn job_funded<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: RealmTarget,
) -> Result<RealmId, Fault<H::Error>>
where
    H: HeapHost,
{
    let chain = match target {
        RealmTarget::Handler { source, function } => Chain::job(source, function),
        RealmTarget::Direct(owner) => {
            budget.charge_fuel(host, 1).await?;
            return heap.realm_of(owner);
        }
    };
    let realm = walk(host, budget, heap, chain).await?;
    Ok(realm.unwrap_or_else(|| heap.realm()))
}

async fn walk<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    mut chain: Chain,
) -> Result<Option<RealmId>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        if let ControlFlow::Break(realm) = chain.step(heap)? {
            return Ok(realm);
        }
    }
}
