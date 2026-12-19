//@ check-fail
//@ diagnostic-span: 5..65
use jillclimb_host_roots::{RootHost, Roots};
use jillclimb_policy::Budget;
pub fn check<H: RootHost>(roots: &mut Roots<'_, H>, other: &mut Budget) {
    roots.issuer = jillclimb_snapshot::RootIssuer::issue(other);
    //~^ ERROR E0616
    let _ = roots.account();
}
