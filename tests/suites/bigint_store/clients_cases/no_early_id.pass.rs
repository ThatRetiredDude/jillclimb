//@ check-pass
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
pub async fn capture<H: BigIntHost>(table: &mut BigInts<H>, host: &H,
    budget: &mut Budget, out: &mut u32) {
    if let Ok(id) = table.intern64(host, budget, 1, false).await {
        *out = id.index();
    }
}
