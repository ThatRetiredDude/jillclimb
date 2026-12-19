//@ check-fail
//@ diagnostic-span: 13..31
use jillclimb_host_roots::{RootHost, Roots};
use jillclimb_policy::Budget;
use jillclimb_snapshot::{Decoder, Reader, RootKey};
pub fn reload<'h, H: RootHost, R: Reader>(
    host: &'h H, table: &mut Roots<'h, H>, key: RootKey,
    d: &mut Decoder<'_, H, R>, b: &mut Budget
) {
    if let Ok(handle) = table.claim(key) {
        if let Ok(restored) = Roots::restore(host, d, b, |_| Ok(())) {
            *table = restored;
            //~^ ERROR E0506
            drop(handle);
        }
    }
}
