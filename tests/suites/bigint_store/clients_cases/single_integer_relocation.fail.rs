//@ check-fail
//@ diagnostic-span: 5..41
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
use jillclimb_gc::{Gc, Result};
pub fn compact<H: BigIntHost>(
    table: &mut BigInts<H>, gc: &mut Gc<'_>, budget: &mut Budget
) -> Result {
    let trace = table.gc_roots(gc)?;
    while gc.pop()?.is_some() {}
    *table = BigInts::new(); gc.plan()?;
    //~^ ERROR E0506
    trace.compact(gc, budget)
}
