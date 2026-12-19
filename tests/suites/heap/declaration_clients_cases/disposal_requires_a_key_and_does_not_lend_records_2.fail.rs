//@ check-fail
//@ diagnostic-span: 13..115
use jillclimb_heap::{DisposalKey, Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn finish<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, key: DisposalKey, id: ObjectId
) {
    let _ = id;
    let _ = heap.transition_promises(host, budget, id, key.promise(), |_, a, b| { core::mem::swap(a, b); Ok(()) });
    //~^ ERROR E0599
}
