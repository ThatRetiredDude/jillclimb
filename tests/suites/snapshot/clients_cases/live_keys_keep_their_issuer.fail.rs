//@ check-fail
//@ diagnostic-span: 19..36
use jillclimb_host_roots::{Retain, RootHost, Roots};
use jillclimb_snapshot::RootKey;
pub fn check<H: RootHost>(table: &Roots<'_, H>, key: RootKey) {
    let _ = table.resolve(key.id());
    //~^ ERROR E0308
    let _ = table.claim(key);
}
