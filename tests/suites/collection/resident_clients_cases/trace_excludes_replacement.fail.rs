//@ check-fail
//@ diagnostic-span: 5..40
use jillclimb_collection::{CollectionSlot, KeyedTables};
use jillclimb_gc::{Gc, Result};
use jillclimb_policy::Budget;

pub fn relocate(tables: &mut KeyedTables<Vec<CollectionSlot>, ()>,
                gc: &mut Gc<'_>, budget: &mut Budget) -> Result {
    let trace = tables.gc_roots(gc)?;
    core::mem::take(tables); gc.plan()?;
    //~^ ERROR E0499
    trace.compact(gc, budget)
}
