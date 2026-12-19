//@ check-fail
//@ diagnostic-span: 5..56
use jillclimb_heap::{GlobalBatch, HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, StringId};

pub fn declare<H: HeapHost>(
    mut batch: GlobalBatch<'_, H>, host: &H, budget: &mut Budget,
    id: ObjectId, name: StringId, other: &mut OwnedHeap<H>
) {
    let _ = batch.stage_global_var(host, budget, name);
    let _ = batch.prevent_extensions(host, budget, id);
    //~^ ERROR E0599
    let _ = batch.commit(host, budget);
}
