//@ check-fail
//@ diagnostic-span: 20..44
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_heap::HeapHost;
use jillclimb_view_access::Views;
use jillclimb_view_reference::Assignment;
pub fn reply<H: HeapHost + BufferHost + BigIntHost>(
   state: &Views<'_, H>, pending: Assignment
) {
   let _ = pending.check_stores(state.heap);
   //~^ ERROR E0308
}
