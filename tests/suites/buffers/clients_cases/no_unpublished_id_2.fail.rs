//@ check-fail
//@ diagnostic-span: 5..25
use jillclimb_buffers::{BufferHost, BufferId, Prepared};
use jillclimb_policy::Fault;
pub fn build<H: BufferHost>(pending: Prepared<'_, H>, _source: BufferId) -> Result<BufferId, Fault<H::Error>> {
    Ok(BufferId::new(0))
    //~^ ERROR E0599
}
