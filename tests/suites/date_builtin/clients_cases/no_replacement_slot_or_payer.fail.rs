//@ check-fail
//@ diagnostic-span: 49..60
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn finish<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, id: ObjectId, _peer: &mut Budget,
) {
    if let Ok(Some((receiver, date))) = heap.date_receiver(id) {
        if let Ok(slot) = heap.date_write(host, budget, id) {
        //~^ ERROR E0308
            let _ = slot.set(date);
        }
    }
}
