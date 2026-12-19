//@ check-pass
use jillclimb_gc::{Gc, Result};
use jillclimb_policy::Budget;
use jillclimb_suspension::{FrameTrace, Slot};
use jillclimb_value::Value;

fn compact(
    trace: FrameTrace<'_, u32, Vec<Value>, Vec<Slot<u32, Vec<Value>>>>,
    gc: &mut Gc<'_>,
    budget: &mut Budget,
) -> Result {
    trace.compact(gc, budget, |_, _, plan| {
        let mut other = Gc::new(&mut [], [0; 8], &|| false)?;
        other.plan()?;
        plan.check()
    })
}
