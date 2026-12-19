//@ check-pass
use jillclimb_heap::{Batch, HeapHost, SegmentStep};
use jillclimb_policy::Budget;

pub fn advance<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, step: SegmentStep
) {
    // edit
    let _ = batch.commit_segment(host, budget, step);
    // replay
}
