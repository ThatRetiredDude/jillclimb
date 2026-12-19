//@ check-pass
use jillclimb_heap::{Batch, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let _ = batch.commit_kind(host, budget, id, ObjectKind::Error);
}
