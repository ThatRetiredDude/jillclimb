//@ check-fail
//@ diagnostic-span: 9..63
use jillclimb_heap::{AwaitHandlers, Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub fn retire<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId, sent: Value
) {
    if let Ok(pair) = AwaitHandlers::resume(host, budget, heap, id, sent) {
        *pair.slots[0] = jillclimb_heap::ObjectKind::Ordinary;
        //~^ ERROR E0616
        let _ = pair.complete(budget, None);
    }
}
