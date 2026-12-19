//@ check-pass
use jillclimb_heap::{GlobalBatch, HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, StringId};

pub fn declare<H: HeapHost>(
    mut batch: GlobalBatch<'_, H>, host: &H, budget: &mut Budget,
    id: ObjectId, name: StringId, other: &mut OwnedHeap<H>
) {
    let _ = batch.stage_global_var(host, budget, name);
    // update
    let _ = batch.commit(host, budget);
}
