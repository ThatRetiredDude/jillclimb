//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::{JobHost, Jobs, Reactions};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, RealmId};
pub fn publish<H: HeapHost + JobHost<RequestOwner=jillclimb_heap::RequestOwner>>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, jobs: &mut Jobs<H>,
    id: ObjectId, reaction: Reactions, realm: RealmId
) {
    let _ = heap.batch().commit_reaction(host, budget, jobs, id, reaction, realm);
}
