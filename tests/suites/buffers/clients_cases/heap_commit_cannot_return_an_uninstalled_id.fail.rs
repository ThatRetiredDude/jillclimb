//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_buffers::{BufferHost, BufferId, HeapPublication};
use jillclimb_policy::Fault;
pub fn install<H: BufferHost>(
    pending: HeapPublication<'_, H>, destination: &mut Option<BufferId>,
) -> Result<(), Fault<H::Error>> {
    let _ = destination; pending.commit()
    //~^ ERROR E0061
}
