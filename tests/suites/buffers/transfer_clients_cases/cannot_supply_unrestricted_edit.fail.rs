//@ check-fail
//@ diagnostic-span: 10..68
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_policy::{Budget, Fault};
pub async fn write<H: BufferHost>(span: Span, h: &H, b: &mut Budget, store: &mut Buffers<H>)
    -> Result<(), Fault<H::Error>> {
    span.edit(h, b, store, |writes, budget| writes.reverse(budget)).await
    //~^ ERROR E0624
}
