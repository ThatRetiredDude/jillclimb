//@ check-fail
//@ diagnostic-span: 13..119
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_policy::Budget;
pub fn enqueue<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>, jobs:&mut Jobs<H>,
    load:Import, request:jillclimb_heap::PreparedImport, mut copy:Promise, mut other:Promise
) {
    let _ = heap.enqueue_import(host, budget, jobs, request); let _ = heap.enqueue_import(host, budget, jobs, request);
    //~^ ERROR E0382
}
