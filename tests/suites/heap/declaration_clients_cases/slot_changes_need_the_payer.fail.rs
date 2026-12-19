//@ check-fail
//@ diagnostic-span: 13..27
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn replace<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let _ = heap.set_kind( id, ObjectKind::Error);
    //~^ ERROR E0599
}
