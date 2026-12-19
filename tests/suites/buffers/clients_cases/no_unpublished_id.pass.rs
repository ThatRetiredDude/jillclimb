//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Prepared};
use jillclimb_policy::Fault;
pub fn build<H: BufferHost>(pending: Prepared<'_, H>, _source: BufferId) -> Result<BufferId, Fault<H::Error>> {
    pending.commit()
}
