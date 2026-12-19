//@ check-pass
use jillclimb_heap::{Heap, HeapHost, ProxyKind, ProxySlots};
use jillclimb_policy::Budget;

pub fn create<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, slots: ProxySlots
) {
    let _ = heap.create_revocable_proxy(host, budget, ProxyKind::Object, slots, None);
}
