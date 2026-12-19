//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_heap::{Heap, HeapHost, CollectionStep};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;

pub fn advance<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, step: CollectionStep, other: ObjectId
) {
    let _ = other;
    let _ = heap.batch().commit_collection_step(host, budget, step);
    drop(step);
    //~^ ERROR E0382
}
