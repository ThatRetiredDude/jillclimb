//@ check-pass
use jillclimb_host_roots::{RootHost, RootTrace};
pub fn relocate<'a, 'h, 'g, H: RootHost>(
    mut roots: RootTrace<'a, 'h, 'g, H>, mut peer: RootTrace<'a, 'h, 'g, H>,
) {
    core::mem::swap(&mut roots, &mut peer);
    if roots.collector().plan().is_ok() {
        let _ = roots.compact();
    }
}
