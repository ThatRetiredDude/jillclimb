//@ check-fail
//@ diagnostic-span: 13..81
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{Callback, JobHost, Jobs, Promise, Reactions, Resolver};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, RealmId};
pub fn enqueue<H: HeapHost + JobHost<RequestOwner=RequestOwner>>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>, jobs:&mut Jobs<H>,
    mut copy:Promise, pair:Resolver, reaction:Reactions, target:ObjectId, callback:Callback
) {
    let _ = heap.batch().commit_reaction(host, budget, jobs, copy.id(), reaction, RealmId::PRIMARY);
    let _ = heap.edit_promise(host, budget, pair.promise()).unwrap().adopt(jobs, pair, target, callback);
    //~^ ERROR E0624
}
