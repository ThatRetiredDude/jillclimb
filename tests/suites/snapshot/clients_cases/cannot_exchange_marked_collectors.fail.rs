//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_host_roots::{RootHost, RootTrace};
pub fn relocate<'a, 'h, 'g, H: RootHost>(
    mut roots: RootTrace<'a, 'h, 'g, H>, mut peer: RootTrace<'a, 'h, 'g, H>,
) {
    core::mem::swap(roots.collector(), peer.collector());
    //~^ ERROR E0277
    if roots.collector().plan().is_ok() {
        let _ = roots.compact();
    }
}
