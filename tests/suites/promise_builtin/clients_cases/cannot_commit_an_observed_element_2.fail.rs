//@ check-fail
//@ diagnostic-span: 19..64
use jillclimb_heap::{Batch, ElementStep, HeapHost};
pub fn close<H: HeapHost>(host: &H, budget: &mut jillclimb_policy::Budget,
    batch: Batch<'_, H>, step: ElementStep) {
    let _item = step.next();
    let _ = batch.commit_element(host, budget, _item.id(), step);
    //~^ ERROR E0061
    // after
}
