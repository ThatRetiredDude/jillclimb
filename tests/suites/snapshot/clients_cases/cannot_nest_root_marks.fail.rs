//@ check-fail
//@ diagnostic-span: 13..45
use jillclimb_host_roots::{RootHost, RootTrace, Roots};
pub fn plan<H: RootHost>(mut mark: RootTrace<'_, '_, '_, H>, other: &Roots<'_, H>) {
    let _ = other.is_empty();
    let _ = other.gc_roots(mark.collector());
    //~^ ERROR E0308
}
