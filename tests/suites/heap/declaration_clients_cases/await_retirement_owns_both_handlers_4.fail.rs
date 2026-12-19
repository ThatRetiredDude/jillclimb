//@ check-fail
//@ diagnostic-span: 9..82
use jillclimb_heap::{AwaitHandlers, Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub fn retire<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId, sent: Value
) {
    if let Ok(pair) = AwaitHandlers::resume(host, budget, heap, id, sent) {
        let _ = pair.owner();
        let _ = pair.complete(budget, None); let _ = pair.complete(budget, None);
        //~^ ERROR E0382
    }
}
