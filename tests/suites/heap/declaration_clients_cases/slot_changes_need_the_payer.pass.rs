//@ check-pass
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn replace<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let _ = heap.replace_kind(host, budget, id, ObjectKind::Error);
}
