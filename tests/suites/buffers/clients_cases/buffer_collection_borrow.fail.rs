//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_gc::{Gc, Result};
use jillclimb_policy::Budget;
pub fn run<H: BufferHost>(store: &mut Buffers<H>, gc: &mut Gc<'_>,
    budget: &mut Budget, _host: &H, _id: BufferId) -> Result {
    let trace = store.gc_trace(gc)?;
    let _ = store.detach(_host, budget, _id); gc.plan()?;
    //~^ ERROR E0499
    trace.compact(gc, budget)
}
