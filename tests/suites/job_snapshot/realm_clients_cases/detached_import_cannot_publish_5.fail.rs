//@ check-fail
//@ diagnostic-span: 13..117
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_policy::Budget;
pub fn enqueue<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>, jobs:&mut Jobs<H>,
    load:Import, request:jillclimb_heap::PreparedImport, mut copy:Promise, mut other:Promise
) {
    let _ = heap.edit_promise(host, budget, copy.id()).unwrap().import(jobs, host, budget, load.referrer, load.name);
    //~^ ERROR E0624
}
