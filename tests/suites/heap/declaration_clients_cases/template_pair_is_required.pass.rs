//@ check-pass
use jillclimb_heap::{Batch, HeapHost, TemplateSite};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, site: TemplateSite, _array: ObjectId
) {
    let _ = batch.template(host, budget, site);
}
