//@ check-fail
//@ diagnostic-span: 9..36
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub async fn register<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, owner: ObjectId, target: Value
) {
    if let Ok(Some(registry)) = heap.registry(budget, owner) {
        let _ = budget.check(host);
        //~^ ERROR E0499
        let _ = registry.register(host, target, Value::Null, target).await;
        // after
    }
}
