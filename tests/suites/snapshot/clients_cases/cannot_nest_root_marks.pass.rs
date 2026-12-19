//@ check-pass
use jillclimb_host_roots::{RootHost, RootTrace, Roots};
pub fn plan<H: RootHost>(mut mark: RootTrace<'_, '_, '_, H>, other: &Roots<'_, H>) {
    let _ = other.is_empty();
    let _ = mark.collector().plan();
}
