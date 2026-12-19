//@ check-fail
//@ diagnostic-span: 9..54
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::{Budget, Fault};
pub fn write<H: BufferHost>(host: &H, payer: &mut Budget, store: &mut Buffers<H>, id: BufferId) -> Result<(), Fault<H::Error>> {
    if let Some(bytes) = store.extension_write(host, payer, id)? {
        payer.check(host)?; bytes.into_mut().fill(0);
        //~^ ERROR E0499
    }
    Ok(())
}
