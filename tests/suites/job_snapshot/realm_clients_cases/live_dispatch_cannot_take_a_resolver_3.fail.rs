//@ check-fail
//@ diagnostic-span: 12..70
use jillclimb_heap::{Heap,HeapHost,RequestOwner};
use jillclimb_jobs::{Dispatch,Job,JobHost,Jobs,QueueOwner};
use jillclimb_policy::Budget;
pub fn run<H:HeapHost+JobHost<RequestOwner=RequestOwner>>(jobs:&mut Jobs<H>,host:&H,
    heap:&Heap<H>, budget:&mut Budget, prepared:Dispatch, other:Job) {
    let _= jobs.dispatch(&(),&QueueOwner::EMPTY,host,budget,prepared);
    //~^ ERROR E0308
}
