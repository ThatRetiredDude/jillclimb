//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::{Budget, Fault};
pub fn write<H: BufferHost>(host: &H, payer: &mut Budget, store: &mut Buffers<H>, id: BufferId) -> Result<(), Fault<H::Error>> {
    if let Some(bytes) = store.extension_write(host, payer, id)? {
        bytes.into_mut().fill(0);
    }
    Ok(())
}
