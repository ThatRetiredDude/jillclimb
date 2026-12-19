//@ check-fail
//@ diagnostic-span: 5..24
use jillclimb_heap::{Heap, HeapHost, StringStep};
use jillclimb_policy::Budget;

pub fn advance<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, step: StringStep
) {
    let _ = step.index;
    //~^ ERROR E0616
    let _ = heap.batch().commit_string_step(host, budget, step);
    // replay
}
