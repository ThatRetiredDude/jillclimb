//@ check-fail
//@ diagnostic-span: 13..36
use jillclimb_bigint_store::{BigIntHost, Scratch};
pub fn inspect<H: BigIntHost>(scratch: &mut Scratch<'_, H>) {
    let _ = scratch.buffer.as_mut();
    //~^ ERROR E0616
}
