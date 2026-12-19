//@ check-fail
//@ diagnostic-span: 13..62
use jillclimb_heap::{Batch, HeapHost, TemplateSite};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(
    batch: Batch<'_, H>, host: &H, budget: &mut Budget, site: TemplateSite, _array: ObjectId
) {
    let _ = batch.commit_template(host, budget, site, _array);
    //~^ ERROR E0624
}
