//@ check-fail
//@ diagnostic-span: 5..54
use jillclimb_host_roots::{RootHost, RootTrace};
pub fn compact<H: RootHost>(roots: RootTrace<'_, '_, '_, H>) {
    let _ = roots.compact(); let _ = roots.compact();
    //~^ ERROR E0382
}
