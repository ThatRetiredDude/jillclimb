//@ check-fail
//@ diagnostic-span: 13..89
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_policy::Budget;
pub fn enqueue<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>, jobs:&mut Jobs<H>,
    load:Import, request:jillclimb_heap::PreparedImport, mut copy:Promise, mut other:Promise
) {
    let _ = heap.reject_import(host, budget, load.promise, jillclimb_value::Value::Null);
    //~^ ERROR E0308
}
