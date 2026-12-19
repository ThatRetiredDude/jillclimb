//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
use jillclimb_gc::{Gc, Result};
pub fn compact<H: BigIntHost>(
    table: &mut BigInts<H>, gc: &mut Gc<'_>, budget: &mut Budget
) -> Result {
    let trace = table.gc_roots(gc)?;
    while gc.pop()?.is_some() {}
    gc.plan()?;
    trace.compact(gc, budget)?; trace.compact(gc, budget)
    //~^ ERROR E0382
}
