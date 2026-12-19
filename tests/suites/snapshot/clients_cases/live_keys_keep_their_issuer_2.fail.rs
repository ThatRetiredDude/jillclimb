//@ check-fail
//@ diagnostic-span: 19..34
use jillclimb_host_roots::{Retain, RootHost, Roots};
use jillclimb_snapshot::RootKey;
pub fn check<H: RootHost>(table: &Roots<'_, H>, key: RootKey) {
    let _ = table.resolve(key);
    let _ = table.claim(key.id());
    //~^ ERROR E0308
}
