//@ check-fail
//@ diagnostic-span: 13..52
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Promise, SettlementPlan};
use jillclimb_policy::Budget;
pub fn publish<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, plan:SettlementPlan<'_,H>) {
    let _ = heap.settle_promise(host, budget, plan);
    //~^ ERROR E0308
}
