//@ check-fail
//@ diagnostic-span: 5..37
use jillclimb_suspension::Slot;
fn exchange(a: &mut Slot<(), ()>, b: &mut Slot<(), ()>) {
    a.row = 1; core::mem::swap(a, b);
    //~^ ERROR E0616
}
