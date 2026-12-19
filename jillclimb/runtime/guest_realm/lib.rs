//! Create another ECMAScript realm in one host-authorized instance.
#![no_std]

use core::pin::pin;

use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_extension::RealmSetup;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_value::ObjectId;

/// Publish the new realm only while the host still allows child realms.
pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    environments: &mut Environments<H>,
    setup: &RealmSetup,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + SecondaryRealmHost,
{
    jillclimb_realm_permission::authorize(host, budget).map_err(Fault::widen)?;
    let (slots, units) = jillclimb_bootstrap::additional_capacity().ok_or(Fault::Overflow)?;
    let (objects, text) = setup.capacity(host, budget)?;
    let slots = slots.checked_add(objects).ok_or(Fault::Overflow)?;
    let units = units.checked_add(text).ok_or(Fault::Overflow)?;
    pin!(environments.reserve_with(host, budget, 1, async |memory| {
        pin!(heap.reserve(host, memory, slots, units)).await
    }))
    .await?;
    jillclimb_realm_permission::authorize(host, budget).map_err(Fault::widen)?;
    let caller = heap.realm();
    let batch =
        jillclimb_bootstrap::populate(host, budget, heap.batch(), environments.next_index()?)?;
    let realm = batch.realm();
    let (mut batch, result) = setup.install(host, budget, batch)?;
    batch.enter_realm(caller)?;
    environments.create_global(host, budget, realm)?;
    batch.commit();
    Ok(result)
}
