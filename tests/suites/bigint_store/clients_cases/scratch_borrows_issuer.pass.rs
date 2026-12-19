//@ check-pass
use jillclimb_bigint_store::{BigIntHost, Scratch};
use jillclimb_policy::Budget;
pub async fn inspect<H: BigIntHost>(host: H, budget: &mut Budget) {
    let mut scratch = Scratch::new(&host, budget, 1).await.unwrap();
    let _ = scratch.borrow();
}
