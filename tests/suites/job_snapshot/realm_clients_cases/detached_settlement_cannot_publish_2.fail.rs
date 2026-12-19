//@ check-fail
//@ diagnostic-span: 13..59
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Promise, SettlementPlan};
use jillclimb_policy::Budget;
pub fn publish<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(host:&H,budget:&mut Budget,
    heap:&mut Heap<H>, plan:SettlementPlan<'_,H>, mut copy:Promise) {
    let _ = plan.commit_to(&(), host, budget, copy.edit());
    //~^ ERROR E0308
}
