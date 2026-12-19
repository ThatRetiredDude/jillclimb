//@ check-fail
//@ diagnostic-span: 51..97
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn update<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId) {
    let _ = heap.step_generator(host, budget, id, jillclimb_heap::GeneratorState::SuspendedStart);
    //~^ ERROR E0308
    let _ = heap.prepare_generator_close(host, budget, id);
}
