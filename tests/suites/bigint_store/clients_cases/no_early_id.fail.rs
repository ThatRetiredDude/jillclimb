//@ check-fail
//@ diagnostic-span: 27..103
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
pub async fn capture<H: BigIntHost>(table: &mut BigInts<H>, host: &H,
    budget: &mut Budget, out: &mut u32) {
    if let Ok(id) = table.intern64_with(host, budget, 1, false, |_, id| { *out = id.index(); Ok(id) }).await {
    //~^ ERROR E0599
        *out = id.index();
    }
}
