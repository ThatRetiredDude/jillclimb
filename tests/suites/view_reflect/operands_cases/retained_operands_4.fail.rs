//@ check-fail
//@ diagnostic-span: 13..101
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::Call;
use jillclimb_heap::HeapHost;
use jillclimb_value::Value;
use jillclimb_view_access::Views;
use jillclimb_view_reflect::{Target, Resume, resume};
pub async fn reply<H: HeapHost + BufferHost + BigIntHost>(
    state: &mut Views<'_, H>, target: Target<'_, '_, H>, pending: Resume,
    ordinary: jillclimb_object_property::Resume, other: Call<'_>, value: Value)
{
    let _ = target.begin().await;
    let _ = resume(state, pending, Ok(value)).await;
    let _ = jillclimb_object_property::resume(state.host, state.budget, state.heap, ordinary, other, Ok(value)).await;
    //~^ ERROR E0061
}
