//@ check-fail
//@ diagnostic-span: 63..79
use jillclimb_heap::{BufferedMode, Heap, HeapHost, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn create<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget,
    source: ObjectId, mode: BufferedMode, copy: ObjectKind) {
    let _ = heap.create_buffered_helper(host, budget, source, None, copy, None);
    //~^ ERROR E0308
}
