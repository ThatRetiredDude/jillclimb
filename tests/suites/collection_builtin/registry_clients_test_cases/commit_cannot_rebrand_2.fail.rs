//@ check-fail
//@ diagnostic-span: 5..96
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn update<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId) {
    let _ = heap.step_generator(host, budget, id, jillclimb_heap::GeneratorStep::Finish);
    if let Ok(mut close) = heap.prepare_generator_close(host, budget, id) { close.owner = id; }
    //~^ ERROR E0616
}
