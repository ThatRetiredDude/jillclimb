//@ check-fail
//@ diagnostic-span: 13..66
use jillclimb_host_roots::{Retain, RootHost, Roots};
use jillclimb_snapshot::RootKey;
pub fn check<H: RootHost>(table: &Roots<'_, H>, key: RootKey) {
    let _ = table.resolve(key);
    let _ = RootKey::new(table.account().ok().unwrap(), key.id());
    //~^ ERROR E0308
}
