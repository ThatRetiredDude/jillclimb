//@ check-fail
//@ diagnostic-span: 13..19
use jillclimb_host_roots::{OwnedValue, Publication};
use jillclimb_policy::{Budget, Host};

pub fn deliver(host: &impl Host, budget: &mut Budget, peer: &mut Budget, root: OwnedValue<'_>) {
    let publication = Publication::new(host, budget);
    let _ = budget.check(host);
    //~^ ERROR E0499
    let _ = publication.input(root);
}
