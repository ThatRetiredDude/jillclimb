//@ check-pass
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Jobs, Promise, Issue};
use jillclimb_policy::Budget;
pub fn take<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, jobs:&mut Jobs<H>, mut copy:Promise, pair:Issue) {
    let _ = heap.batch().commit_issue(host, budget, jobs, pair);
}
