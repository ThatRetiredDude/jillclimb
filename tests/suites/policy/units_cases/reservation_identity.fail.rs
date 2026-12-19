//@ check-fail
//@ diagnostic-span: 5..34
use jillclimb_policy::{Budget, Reservation};
pub fn borrow(a: &mut Reservation<'_>, b: &mut Budget) {
    core::mem::swap(&mut **a, b);
    //~^ ERROR E0277
}
