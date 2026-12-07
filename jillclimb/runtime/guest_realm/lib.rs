//! Create another ECMAScript realm in one host-authorized instance.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_environment::{EnvironmentHost, Environments};
use jillclimb_extension::RealmSetup;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::ObjectId;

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
    Environments::authorize_secondary(host, budget)?;
    let (slots, units) = jillclimb_bootstrap::additional_capacity().ok_or(Fault::Overflow)?;
    let (objects, text) = setup.capacity(host, budget)?;
    let slots = slots.checked_add(objects).ok_or(Fault::Overflow)?;
    let units = units.checked_add(text).ok_or(Fault::Overflow)?;
    pin!(environments.reserve_with(host, budget, 1, async |memory| {
        pin!(heap.reserve(host, memory, slots, units)).await
    }))
    .await?;
    Environments::authorize_secondary(host, budget)?;
    let caller = heap.realm();
    let mut batch = heap.batch();
    let realm =
        jillclimb_bootstrap::populate(host, budget, &mut batch, environments.next_index()?)?;
    let result = setup.install(host, budget, &mut batch)?;
    batch.enter_realm(caller)?;
    environments.create_global(host, budget, realm)?;
    batch.commit();
    Ok(result)
}
