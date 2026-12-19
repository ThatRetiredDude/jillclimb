//@ check-fail
//@ diagnostic-span: 30..108
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_proxy_call::begin;
pub fn request<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    proxy: jillclimb_value::ObjectId, call: Call<'_>
) {
    drop(begin(host, budget, heap, Some(jillclimb_heap::ProxySlots { target: proxy, handler: proxy }), call));
    //~^ ERROR E0308
}
