//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Callback, JobHost, Jobs, Promise, Reactions, Resolver};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, RealmId};
pub fn enqueue<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>, jobs:&mut Jobs<H>,
    mut copy:Promise, pair:Resolver, reaction:Reactions, target:ObjectId, callback:Callback
) {
    let _ = heap.batch().commit_reaction(host, budget, jobs, copy.id(), reaction, RealmId::PRIMARY);
    let _ = copy.edit().adopt(jobs, host, budget, pair, target, callback);
    //~^ ERROR E0271
}
