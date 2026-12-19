//@ check-fail
//@ diagnostic-span: 64..71
use jillclimb_heap::{Heap, HeapHost, IteratorCapture};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn wrap<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId,
) {
    if let Ok(_header) = heap.kind(id) {
        let _ = heap.create_iterator_capture(host, budget, id, _header);
        //~^ ERROR E0308
    }
}
