//@ check-fail
//@ diagnostic-span: 28..39
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
pub fn edit<H: BufferHost>(host: &H, store: &mut Buffers<H>, budget: &mut Budget,
    id: BufferId) -> Option<()> {
    let (_, bytes) = store.get_mut(id).ok()?;
    //~^ ERROR E0061
    bytes.fill(0);
    Some(())
}
