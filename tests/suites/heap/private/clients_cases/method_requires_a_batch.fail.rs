//@ check-fail
//@ diagnostic-span: 18..56
use jillclimb_heap::{Heap, HeapHost, PrivateElement};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, PrivateId, Value};

fn install<H: HeapHost>(heap: &mut Heap<H>, h: &H, b: &mut Budget,
                         owner: ObjectId, key: PrivateId, element: PrivateElement) {
    let _ = heap.add_private(h, b, owner, key, element);
    //~^ ERROR E0599
}
