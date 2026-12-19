//@ check-fail
//@ diagnostic-span: 48..59
use jillclimb_buffer_span::{Span, Within};
use jillclimb_buffers::BufferId;
use jillclimb_typed_array::{Buffer, TypedArray};
pub fn plan(id: BufferId, view: TypedArray, shape: Buffer, other: Span) {
    let _ = Within::new::<()>(id, view, shape, 0, other, 2);
    //~^ ERROR E0308
}
