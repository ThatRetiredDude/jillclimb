//@ check-fail
//@ diagnostic-span: 18..73
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn open<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, source: ObjectId) {
    let _ = heap.create_segment_iterator(host, budget, source, None, 42);
    //~^ ERROR E0061
}
