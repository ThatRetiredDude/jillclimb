//@ check-fail
//@ diagnostic-span: 58..111
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
pub async fn load<H: BigIntHost>(store: &mut BigInts<H>, host: &H,
    budget: &mut Budget, words: &[[u8; 4]]) {
    let _ = jillclimb_bigint_ops::constant(host, budget, store, words.iter().copied().map(u32::from_le_bytes)).await;
    //~^ ERROR E0308
}
