//@ check-fail
//@ diagnostic-span: 5..70
use jillclimb_buffers::{BufferHost, BufferId, Buffers, ObsoleteMirror};
use jillclimb_policy::{Budget, Fault};
pub fn retire<H: BufferHost>(buffers: &mut Buffers<H>, host: &H,
    payer: &mut Budget, id: BufferId, memory: ObsoleteMirror<'_>,
    _other: ObsoleteMirror<'_>) -> Result<(), Fault<H::Error>> {
    let loan = buffers.retirement(host, id, memory)?;
    let _ = buffers.retirement(host, id, _other)?; loan.commit(payer)
    //~^ ERROR E0499
}
