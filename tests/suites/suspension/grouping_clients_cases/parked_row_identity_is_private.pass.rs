//@ check-pass
use jillclimb_suspension::Slot;
fn exchange(a: &mut Slot<(), ()>, b: &mut Slot<(), ()>) {
    core::mem::swap(a, b);
}
