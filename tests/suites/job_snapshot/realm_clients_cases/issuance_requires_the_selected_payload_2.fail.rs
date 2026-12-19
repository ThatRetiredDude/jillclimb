//@ check-fail
//@ diagnostic-span: 53..98
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Jobs, Issue};
use jillclimb_policy::Budget;
pub fn take<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, jobs:&mut Jobs<H>, selected:Issue) {
    let _ = heap.batch().commit_issue(host, budget, jobs, selected); let _ = selected.resolver();
    //~^ ERROR E0382
}
