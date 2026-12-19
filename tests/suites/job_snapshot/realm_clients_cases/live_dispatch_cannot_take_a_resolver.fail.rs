//@ check-fail
//@ diagnostic-span: 12..33
use jillclimb_heap::{Heap,HeapHost,RequestOwner};
use jillclimb_jobs::{Dispatch,Job,JobHost,Jobs,QueueOwner};
use jillclimb_policy::Budget;
pub fn run<H:HeapHost+JobHost<RequestOwner=RequestOwner>>(jobs:&mut Jobs<H>,host:&H,
    heap:&Heap<H>, budget:&mut Budget, prepared:Dispatch, other:Job) {
    let _= jobs.pop(host,budget);
    //~^ ERROR E0271
}
