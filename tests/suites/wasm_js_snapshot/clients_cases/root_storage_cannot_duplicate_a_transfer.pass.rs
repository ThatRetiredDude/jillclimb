//@ check-pass
use jillclimb::RootSlot;
pub fn replace(slot: &mut RootSlot) -> RootSlot {
    core::mem::take(slot)
}
