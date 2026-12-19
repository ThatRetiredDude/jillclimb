//@ check-fail
//@ diagnostic-span: 13..88
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(host: &H, heap: &mut Heap<H>, budget: &mut Budget, id: ObjectId) {
    let _ = heap.observe_dependency(host, budget, id, |_| heap.kind(id).map(|_| || ()));
    //~^ ERROR E0502
}
