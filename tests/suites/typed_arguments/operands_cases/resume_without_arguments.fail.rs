//@ check-fail
//@ diagnostic-span: 13..52
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::Call;
use jillclimb_heap::HeapHost;
use jillclimb_typed_arguments::Resume;
use jillclimb_value::Value;
use jillclimb_view_access::Views;
pub async fn reply<H: HeapHost + BufferHost + BigIntHost>(
    state: &mut Views<'_, H>, pending: Resume, other: Call<'_>, value: Value)
{
    let _ = pending.resume(state, other, Ok(value)).await;
    //~^ ERROR E0061
}
