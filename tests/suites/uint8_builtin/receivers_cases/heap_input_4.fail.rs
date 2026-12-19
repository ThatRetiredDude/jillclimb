//@ check-fail
//@ diagnostic-span: 13..50
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::Call;
use jillclimb_heap::HeapHost;
use jillclimb_uint8_builtin::{begin, Format, Method};
use jillclimb_view_access::Views;
pub async fn hex<'a, H: HeapHost + BufferHost + BigIntHost>(
    state: &mut Views<'a, H>, other: Views<'a, H>, call: Call<'_>,
) {
    let pending = begin(state, Method::SetFrom(Format::Hex), call);
    let _ = pending.await; let _ = pending.await;
    //~^ ERROR E0382
}
