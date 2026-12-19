//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
pub fn edit<H: BufferHost>(host: &H, store: &mut Buffers<H>, budget: &mut Budget,
    id: BufferId) -> Option<()> {
    let (_, bytes) = store.get_mut(host, budget, id).ok()?;
    bytes.fill(0);
    Some(())
}
