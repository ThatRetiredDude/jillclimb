//@ check-fail
//@ diagnostic-span: 5..39
use jillclimb_environment::EvaluationTarget;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
pub fn take<H: HeapHost>(target: EvaluationTarget, budget: &Budget,
    heap: &mut Heap<H>) -> Result<(), Fault<H::Error>> {
    let owner = heap.scope_owner(budget)?;
    let current = heap.current_results(budget)?;
    let _ = heap.scope_owner(budget)?;
    //~^ ERROR E0502
    let _ = target.into_promise::<()>(budget, current);
    Ok(())
}
