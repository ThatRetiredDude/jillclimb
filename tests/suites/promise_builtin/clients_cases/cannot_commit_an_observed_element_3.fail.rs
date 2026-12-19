//@ check-fail
//@ diagnostic-span: 17..26
use jillclimb_heap::{Batch, ElementStep, HeapHost};
pub fn close<H: HeapHost>(host: &H, budget: &mut jillclimb_policy::Budget,
    batch: Batch<'_, H>, step: ElementStep) {
    let _item = step.next;
    //~^ ERROR E0616
    let _ = batch.commit_element(host, budget, step);
    // after
}
