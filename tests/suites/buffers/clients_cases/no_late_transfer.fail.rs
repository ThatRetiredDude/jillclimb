//@ check-fail
//@ diagnostic-span: 5..77
use jillclimb_buffers::{BufferHost, BufferId, Prepared};
use jillclimb_policy::Fault;
pub fn build<H: BufferHost>(pending: Prepared<'_, H>, _source: BufferId) -> Result<BufferId, Fault<H::Error>> {
    pending.commit_transfer(_source, jillclimb_typed_array::Transfer::Fixed)
    //~^ ERROR E0599
}
