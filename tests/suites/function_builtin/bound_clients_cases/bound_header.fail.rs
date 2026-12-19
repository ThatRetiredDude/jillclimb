//@ check-fail
//@ diagnostic-span: 5..25
use jillclimb_function_builtin::BoundCall;
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

pub fn prepare<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut OwnedHeap<H>, other: &mut OwnedHeap<H>,
    bound: ObjectId, window: &mut [Value]
) -> Result<(), Fault<H::Error>> {
    let mut plan = BoundCall::new(host, budget, heap, bound, None, 0)?;
    plan.callee = bound;
    //~^ ERROR E0616
    plan.fill(budget, window, &[])
}
