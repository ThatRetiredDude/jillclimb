//@ check-fail
//@ diagnostic-span: 9..51
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub async fn register<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, owner: ObjectId, target: Value
) {
    if let Ok(Some(registry)) = heap.registry(budget, owner) {
        // before
        let _ = registry.register(host, target, Value::Null, target).await;
        let _ = registry.unregister(host, target);
        //~^ ERROR E0382
    }
}
