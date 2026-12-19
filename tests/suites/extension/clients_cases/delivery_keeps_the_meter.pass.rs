//@ check-pass
use jillclimb_host_roots::{OwnedValue, Publication};
use jillclimb_policy::{Budget, Host};

pub fn deliver(host: &impl Host, budget: &mut Budget, peer: &mut Budget, root: OwnedValue<'_>) {
    let publication = Publication::new(host, budget);
    let _ = peer.check(host);
    let _ = publication.input(root);
}
