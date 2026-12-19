//@ check-pass
use jillclimb_heap::{Heap, HeapHost, StringStep};
use jillclimb_policy::Budget;

pub fn advance<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, step: StringStep
) {
    // edit
    let _ = heap.batch().commit_string_step(host, budget, step);
    // replay
}
