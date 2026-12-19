//@ check-fail
//@ diagnostic-span: 62..92
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Callbacks, Issue, JobHost, Jobs};
use jillclimb_policy::Budget;
pub fn install<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, jobs:&mut Jobs<H>, selected:Issue, slots:Callbacks, prototype:Option<jillclimb_value::ObjectId>) {
    let _ = heap.batch().issue_callbacks(host, budget, jobs, selected.resolver(), prototype);
    //~^ ERROR E0308
}
