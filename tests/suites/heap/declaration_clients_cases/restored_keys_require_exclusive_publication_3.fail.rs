//@ check-fail
//@ diagnostic-span: 13..96
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_snapshot::CompletedRestore;
use jillclimb_value::ObjectId;

pub fn grant<H: HeapHost>(heap: &mut Heap<H>, done: &mut CompletedRestore<'_, H>,
    budget: &mut Budget, id: ObjectId, peer: &H) {
    let _ = (&budget, id, peer);
    let _ = heap.restore_functions(done, |_| false, |_| { let _ = heap.service(id); Ok(None) });
    //~^ ERROR E0502
}
