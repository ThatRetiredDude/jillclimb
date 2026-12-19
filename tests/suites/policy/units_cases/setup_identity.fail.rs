//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_policy::{Budget, HostSetup};
pub fn borrow(a: &mut HostSetup<'_>, b: &mut Budget) {
    core::mem::swap(a.budget(), b);
    //~^ ERROR E0277
}
