//@ check-fail
//@ diagnostic-span: 26..75
use jillclimb_heap::{Heap, HeapHost, CollectionStep};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;

pub fn advance<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, step: CollectionStep, other: ObjectId
) {
    let _ = other;
    let _ = heap.batch().commit_collection_step(host, budget, other, step);
    //~^ ERROR E0061
    // after
}
