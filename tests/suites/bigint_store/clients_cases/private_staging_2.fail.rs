//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_bigint_store::{BigIntHost, Prepared};
pub fn consume<H: BigIntHost>(pending: Prepared<'_, H>) {
    let _ = pending.id();
    //~^ ERROR E0624
}
