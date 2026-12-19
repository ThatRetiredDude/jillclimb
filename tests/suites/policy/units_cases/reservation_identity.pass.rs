//@ check-pass
use jillclimb_policy::{Budget, Reservation};
pub fn borrow(a: &mut Reservation<'_>, b: &mut Budget) {
    let _ = (&mut **a, b);
}
