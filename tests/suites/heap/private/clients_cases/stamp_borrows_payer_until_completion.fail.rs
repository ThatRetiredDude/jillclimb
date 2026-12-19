//@ check-fail
//@ diagnostic-span: 5..41
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;

fn stamp<H: HeapHost>(heap: &mut Heap<H>, h: &H, payer: &mut Budget,
                      class: ObjectId, receiver: ObjectId) {
    let work = heap.add_instance_methods(h, payer, class, receiver);
    let _ = payer.account(); drop(work);
    //~^ ERROR E0499
    let _ = payer.account();
}
