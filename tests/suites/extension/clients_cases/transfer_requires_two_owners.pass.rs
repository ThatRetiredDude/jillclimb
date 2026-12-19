//@ check-pass
use jillclimb_host_roots::{OwnedValue, Publication};

pub fn transfer(p: Publication<'_>, first: OwnedValue<'_>, second: OwnedValue<'_>) {
    let _ = p.pair(first, second);
}
