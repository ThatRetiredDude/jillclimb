//@ check-fail
//@ diagnostic-span: 5..66
use jillclimb_bigint_store::{BigIntHost, Prepared};
pub fn consume<H: BigIntHost>(pending: Prepared<'_, H>) {
    let _ = pending.commit(|| ()); let _ = pending.commit(|| ());
    //~^ ERROR E0382
}
