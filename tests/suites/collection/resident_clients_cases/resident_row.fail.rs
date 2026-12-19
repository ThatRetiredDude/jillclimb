//@ check-fail
//@ diagnostic-span: 5..10
use jillclimb_collection::CollectionSlot;

pub fn extract(slot: &mut CollectionSlot) -> CollectionSlot {
    *slot
    //~^ ERROR E0507
}
