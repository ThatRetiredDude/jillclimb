//@ check-pass
use jillclimb_host_roots::{RootHost, Roots};
use jillclimb_policy::Budget;
pub fn check<H: RootHost>(roots: &mut Roots<'_, H>, other: &mut Budget) {
    let _ = other.account();
    let _ = roots.account();
}
