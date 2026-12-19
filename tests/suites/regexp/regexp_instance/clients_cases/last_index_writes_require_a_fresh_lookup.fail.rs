//@ check-fail
//@ diagnostic-span: 13..23
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_regexp_instance::LastIndex;
use jillclimb_value::ObjectId;
pub fn assign<H: HeapHost>(host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    id: ObjectId, prior: LastIndex) {
    let _ = prior.set(host, budget, heap, id, prior.value);
    //~^ ERROR E0599
}
