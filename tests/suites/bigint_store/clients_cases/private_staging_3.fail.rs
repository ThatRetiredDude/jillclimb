//@ check-fail
//@ diagnostic-span: 13..70
use jillclimb_bigint_store::{BigIntHost, Prepared};
pub fn consume<H: BigIntHost>(pending: Prepared<'_, H>) {
    let _ = jillclimb_bigint_store::stage(pending, |_, _, id| Ok(id));
    //~^ ERROR E0425
}
