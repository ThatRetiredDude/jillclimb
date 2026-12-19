//@ check-fail
//@ diagnostic-span: 55..104
use jillclimb_heap::{Batch,HeapHost};
use jillclimb_jobs::Callbacks;
use jillclimb_policy::Budget;
use jillclimb_promise_elements::Kind;
pub fn issue<H:HeapHost>(batch:Batch<'_,H>,host:&H,budget:&mut Budget,pair:Callbacks) {
    let _=batch.commit_handlers(host,budget,None,pair,jillclimb_heap::ElementStep::Append(pair.resolve));
    //~^ ERROR E0599
}
