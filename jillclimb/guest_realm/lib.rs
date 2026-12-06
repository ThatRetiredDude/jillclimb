//! Create another ECMAScript realm in one host-authorized instance.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use environment::{EnvironmentHost, Environments};
use extension::RealmSetup;
use heap::{Heap, HeapHost};
use policy::{Budget, Capability, Fault, Host};
use value::ObjectId;

/// Prepare the new global and intrinsic graph without exposing a partial
/// realm. Charge the original instance and preserve the caller's context.
pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    environments: &mut Environments<H>,
    setup: &RealmSetup,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + EnvironmentHost,
{
    authorize(host, budget)?;
    let (slots, units) = bootstrap::additional_capacity().ok_or(Fault::Overflow)?;
    let (objects, text) = setup.capacity(host, budget)?;
    let slots = slots.checked_add(objects).ok_or(Fault::Overflow)?;
    let units = units.checked_add(text).ok_or(Fault::Overflow)?;
    pin!(environments.reserve_with(host, budget, 1, async |memory| {
        pin!(heap.reserve(host, memory, slots, units)).await
    }))
    .await?;
    authorize(host, budget)?;
    let caller = heap.realm();
    let mut batch = heap.batch();
    let realm = bootstrap::populate(host, budget, &mut batch, environments.next_index()?)?;
    let result = setup.install(host, budget, &mut batch)?;
    batch.enter_realm(caller)?;
    authorize(host, budget)?;
    environments.create_global(host, budget, realm)?;
    batch.commit();
    Ok(result)
}

pub fn authorize<H>(host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    if !host.allow_secondary_realms() {
        return Err(Fault::MissingCapability(Capability::SecondaryRealms));
    }
    budget.check(host)
}
