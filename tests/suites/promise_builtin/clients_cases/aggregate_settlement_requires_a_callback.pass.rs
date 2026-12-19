//@ check-pass
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub async fn deliver<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    callee: PendingGetter<ObjectId>, _owner: ObjectId
) {
    let _ = jillclimb_promise_aggregate::settle(host, budget, heap, callee, Value::Null).await;
}
