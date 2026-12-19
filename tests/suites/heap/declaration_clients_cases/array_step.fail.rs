//@ check-fail
//@ diagnostic-span: 5..25
use jillclimb_heap::{ArrayStep, Batch, HeapHost};
use jillclimb_policy::Budget;

pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, step: ArrayStep
) {
    let _ = step.cursor;
    //~^ ERROR E0616
    let _ = batch.commit_array_step(host, budget, step);
    // after
}
