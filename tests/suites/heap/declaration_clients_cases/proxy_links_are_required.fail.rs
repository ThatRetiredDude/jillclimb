//@ check-fail
//@ diagnostic-span: 56..68
use jillclimb_heap::{Heap, HeapHost, ProxyKind, ProxySlots};
use jillclimb_policy::Budget;
pub fn create<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, links: ProxySlots
) {
    let _ = heap.create_proxy(host, budget, ProxyKind::Object, None);
    //~^ ERROR E0308
}
