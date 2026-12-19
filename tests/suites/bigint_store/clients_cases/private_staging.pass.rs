//@ check-pass
use jillclimb_bigint_store::{BigIntHost, Prepared};
pub fn consume<H: BigIntHost>(pending: Prepared<'_, H>) {
    let _ = pending.commit(|| ());
}
