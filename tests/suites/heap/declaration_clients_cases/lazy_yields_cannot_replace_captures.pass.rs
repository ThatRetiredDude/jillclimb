//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    if let Ok(_kind) = heap.kind(id) {
        let _ = heap.batch().commit_lazy_step(host, budget, id, None);
    }
}
