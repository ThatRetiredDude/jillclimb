//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, HeapPublication};
use jillclimb_policy::Fault;
pub fn install<H: BufferHost>(
    pending: HeapPublication<'_, H>, destination: &mut Option<BufferId>,
) -> Result<(), Fault<H::Error>> {
    pending.commit(|id| *destination = Some(id))
}
