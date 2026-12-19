//@ check-fail
//@ diagnostic-span: 27..69
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_value::ObjectId;
fn allocate<H: HeapHost>(heap: &mut Heap<H>, host: &H, id: ObjectId) {
    let _ = |budget| heap.create_executor(host, budget, Some(id), id);
    //~^ ERROR E0061
}
