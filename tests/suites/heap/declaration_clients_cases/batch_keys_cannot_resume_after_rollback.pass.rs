//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn walk<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let mut batch = heap.batch();
    if let Ok(mut keys) = batch.own_keys(host, budget, id) {
        let _ = keys.next(host, budget, &mut batch);
    }
}
