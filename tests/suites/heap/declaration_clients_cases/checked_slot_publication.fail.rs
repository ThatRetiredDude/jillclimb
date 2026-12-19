//@ check-fail
//@ diagnostic-span: 13..32
use jillclimb_heap::{Batch, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let _ = batch.prepare_kind(host, budget, id, ObjectKind::Error);
    //~^ ERROR E0599
}
