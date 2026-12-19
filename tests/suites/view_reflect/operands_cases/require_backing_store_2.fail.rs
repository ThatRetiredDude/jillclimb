//@ check-fail
//@ diagnostic-span: 24..85
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_heap::HeapHost;
use jillclimb_value::ObjectId;
use jillclimb_view_access::{Indexed, Views};
pub fn visit<H: HeapHost + BufferHost + BigIntHost>(
    state: &mut Views<'_, H>, id: ObjectId, prior: Indexed)
{
    let _ = state.heap.prevent_typed_extensions(state.host, state.budget, id, state.buffers);
    let _ = state.heap.typed_keys(state.host, state.budget, id, prior.backing.shape);
    //~^ ERROR E0308
}
