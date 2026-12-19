//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
pub fn edit<H: BufferHost>(host: &H, store: &mut Buffers<H>, budget: &mut Budget,
    id: BufferId) -> Option<()> {
    let (_, bytes) = store.get_mut(host, budget, id).ok()?;
    budget.invalidate(); bytes.fill(0);
    //~^ ERROR E0499
    Some(())
}
