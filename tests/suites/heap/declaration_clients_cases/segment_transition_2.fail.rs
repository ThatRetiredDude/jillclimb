//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_heap::{Batch, HeapHost, SegmentStep};
use jillclimb_policy::Budget;

pub fn advance<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, step: SegmentStep
) {
    let _ = step.iterator;
    //~^ ERROR E0616
    let _ = batch.commit_segment(host, budget, step);
    // replay
}
