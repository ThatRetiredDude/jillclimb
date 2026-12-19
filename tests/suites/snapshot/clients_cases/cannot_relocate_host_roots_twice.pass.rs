//@ check-pass
use jillclimb_host_roots::{RootHost, RootTrace};
pub fn compact<H: RootHost>(roots: RootTrace<'_, '_, '_, H>) {
    let _ = roots.compact();
}
