//@ check-pass
use jillclimb_buffer_span::Span;
use jillclimb_buffers::{BufferHost,Buffers};
use jillclimb_policy::Budget;
pub async fn edit<H: BufferHost>(s: Span, host:&H, buffers:&mut Buffers<H>, payer:&mut Budget, other:&mut Budget) {
    let _ = s.assign(host,payer,buffers, |meter, _, _| {
        let _ = (meter, &mut *other);
        Ok(Ok::<(),()>(()))
    }).await;
}
