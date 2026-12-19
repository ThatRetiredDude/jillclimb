//@ check-pass
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_policy::{Budget, Fault};
pub async fn write<H: BufferHost>(span: Span, h: &H, b: &mut Budget, store: &mut Buffers<H>)
    -> Result<(), Fault<H::Error>> {
    span.copy_from(h, b, store, span, Overlap::Forward).await
}
