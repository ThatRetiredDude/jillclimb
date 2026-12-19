//@ check-fail
//@ diagnostic-span: 42..49
use jillclimb_bigint_store::{BigIntHost, Scratch};
pub fn inspect<H: BigIntHost>(scratch: &mut Scratch<'_, H>) {
    let _ = scratch.borrow().map(|words| words.1);
    //~^ ERROR E0609
}
