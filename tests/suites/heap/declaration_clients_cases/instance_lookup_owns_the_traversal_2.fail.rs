//@ check-fail
//@ diagnostic-span: 5..60
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn walk<H: HeapHost>(
    heap: &Heap<H>, host: &H, budget: &mut Budget, id: ObjectId
) {
    let path = heap.instance_path(host, budget).unwrap();
    let lookup = path.method(id);
    let _ = heap.instance_path(host, budget); drop(lookup);
    //~^ ERROR E0499
}
