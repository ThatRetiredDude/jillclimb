//@ check-fail
//@ diagnostic-span: 9..123
use jillclimb_heap::{Heap, HeapHost, ImportDelivery, ObjectKind};
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
fn deliver<H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, jobs: &mut Jobs<H>,
    owner: ObjectId, evaluation: ObjectId, namespace: ObjectId,
) {
    if let Ok(delivery) = ImportDelivery::evaluating(heap, jobs, owner, evaluation, namespace) {
        let _ = heap.replace_kind(host, budget, evaluation, ObjectKind::Ordinary); let _ = delivery.enqueue(host, budget);
        //~^ ERROR E0499
        let _ = heap.replace_kind(host, budget, evaluation, ObjectKind::Ordinary);
    }
}
