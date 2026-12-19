//@ check-pass
use jillclimb_heap::{ArrayStep, Batch, HeapHost};
use jillclimb_policy::Budget;

pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, step: ArrayStep
) {
    // before
    let _ = batch.commit_array_step(host, budget, step);
    // after
}
