//@ check-fail
//@ diagnostic-span: 19..37
use jillclimb_heap::{ArrayStep, Batch, HeapHost};
use jillclimb_policy::Budget;

pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, step: ArrayStep
) {
    // before
    let _ = batch.prepare_array_step(host, budget, step);
    //~^ ERROR E0599
    // after
}
