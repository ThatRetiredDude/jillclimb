//@ check-pass
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Promise, SettlementPlan};
use jillclimb_policy::Budget;
pub fn publish<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, bound:jillclimb_heap::PreparedSettlement<'_,H>, plan:SettlementPlan<'_,H>, mut copy:Promise) {
    let _ = heap.settle_promise(host, budget, bound);
}
