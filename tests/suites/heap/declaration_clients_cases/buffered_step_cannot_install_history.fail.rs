//@ check-fail
//@ diagnostic-span: 58..68
use jillclimb_heap::{Batch, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};
pub fn advance<H: HeapHost>(batch: Batch<'_, H>, host: &H,
    budget: &mut Budget, id: ObjectId, values: &[Value], copy: ObjectKind) {
    let _ = batch.commit_buffered_step(host, budget, id, Some(copy));
    //~^ ERROR E0308
}
