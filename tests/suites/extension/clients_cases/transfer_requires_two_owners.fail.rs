//@ check-fail
//@ diagnostic-span: 20..32
use jillclimb_host_roots::{OwnedValue, Publication};

pub fn transfer(p: Publication<'_>, first: OwnedValue<'_>, second: OwnedValue<'_>) {
    let _ = p.pair(first, first);
    //~^ ERROR E0382
}
