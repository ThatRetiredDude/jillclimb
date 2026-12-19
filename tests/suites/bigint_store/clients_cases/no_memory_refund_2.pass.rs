//@ check-pass
use jillclimb_bigint_store::{BigIntHost, Scratch};
pub fn inspect<H: BigIntHost>(scratch: &mut Scratch<'_, H>) {
    let _ = scratch.borrow().map(|words| words.len());
}
