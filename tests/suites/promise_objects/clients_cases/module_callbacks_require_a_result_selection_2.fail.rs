//@ check-fail
//@ diagnostic-span: 46..58
use jillclimb_environment::EvaluationTarget;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_promise_objects::Capability;
use jillclimb_value::ObjectId;

async fn issue<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    start: EvaluationTarget, other: EvaluationTarget, id: ObjectId,
) {
    let _ = Capability::module(host, budget, heap, start).await;
    let _ = Capability::module(host, budget, heap, start).await;
    //~^ ERROR E0382
}
