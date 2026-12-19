//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb_collection::CollectionSlot;

pub fn extract(slot: &mut CollectionSlot) -> CollectionSlot {
    slot.clone()
    //~^ ERROR E0599
}
