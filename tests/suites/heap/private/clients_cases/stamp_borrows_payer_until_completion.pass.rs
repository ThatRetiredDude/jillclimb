//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;

fn stamp<H: HeapHost>(heap: &mut Heap<H>, h: &H, payer: &mut Budget,
                      class: ObjectId, receiver: ObjectId) {
    let work = heap.add_instance_methods(h, payer, class, receiver);
    drop(work);
    let _ = payer.account();
}
