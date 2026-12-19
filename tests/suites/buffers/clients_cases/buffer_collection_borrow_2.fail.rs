//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_gc::{Gc, Result};
use jillclimb_policy::Budget;
pub fn run<H: BufferHost>(store: &mut Buffers<H>, gc: &mut Gc<'_>,
    budget: &mut Budget, _host: &H, _id: BufferId) -> Result {
    let trace = store.gc_trace(gc)?;
    gc.plan()?;
    trace.compact(gc, budget)?; trace.compact(gc, budget)
    //~^ ERROR E0382
}
