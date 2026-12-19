//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb::RootSlot;
pub fn replace(slot: &mut RootSlot) -> RootSlot {
    RootSlot::clone(slot)
    //~^ ERROR E0277
}
