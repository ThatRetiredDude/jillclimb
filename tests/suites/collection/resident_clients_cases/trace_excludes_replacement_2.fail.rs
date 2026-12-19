//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_collection::{CollectionSlot, KeyedTables};
use jillclimb_gc::{Gc, Result};
use jillclimb_policy::Budget;

pub fn relocate(tables: &mut KeyedTables<Vec<CollectionSlot>, ()>,
                gc: &mut Gc<'_>, budget: &mut Budget) -> Result {
    let trace = tables.gc_roots(gc)?;
    gc.plan()?;
    trace.compact(gc, budget)?; trace.compact(gc, budget)
    //~^ ERROR E0382
}
