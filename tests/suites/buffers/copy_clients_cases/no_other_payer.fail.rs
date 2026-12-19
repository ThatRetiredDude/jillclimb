//@ check-fail
//@ diagnostic-span: 9..39
use jillclimb_buffer_span::Span;
use jillclimb_buffers::{BufferHost,Buffers};
use jillclimb_policy::Budget;
pub async fn edit<H: BufferHost>(s: Span, host:&H, buffers:&mut Buffers<H>, payer:&mut Budget, other:&mut Budget) {
    let _ = s.assign(host,payer,buffers, |meter, _, _| {
        core::mem::swap(meter, other);
        //~^ ERROR E0277
        Ok(Ok::<(),()>(()))
    }).await;
}
