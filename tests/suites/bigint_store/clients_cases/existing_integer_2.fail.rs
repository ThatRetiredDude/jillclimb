//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::OwnedBudget;
pub async fn convert<H: BigIntHost>(table: &mut BigInts<H>, host: &H,
    budget: &mut OwnedBudget, peer: &mut OwnedBudget) {
    let id = table.intern64(host, budget, 13, false).await.unwrap();
    let pending = table.existing(host, budget, id).unwrap();
    core::mem::swap(budget, peer);
    //~^ ERROR E0499
    let _ = pending.commit(|| ());
}
