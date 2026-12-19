//@ check-pass
use jillclimb_collection::CollectionSlot;

pub fn extract(slot: &mut CollectionSlot) -> CollectionSlot {
    core::mem::take(slot)
}
