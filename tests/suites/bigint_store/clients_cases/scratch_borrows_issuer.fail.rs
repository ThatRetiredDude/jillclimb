//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_bigint_store::{BigIntHost, Scratch};
use jillclimb_policy::Budget;
pub async fn inspect<H: BigIntHost>(host: H, budget: &mut Budget) {
    let mut scratch = Scratch::new(&host, budget, 1).await.unwrap();
    drop(host); let _ = scratch.borrow();
    //~^ ERROR E0505
}
