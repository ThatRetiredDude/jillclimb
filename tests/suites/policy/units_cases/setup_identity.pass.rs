//@ check-pass
use jillclimb_policy::{Budget, HostSetup};
pub fn borrow(a: &mut HostSetup<'_>, b: &mut Budget) {
    let _ = (a.budget(), b);
}
