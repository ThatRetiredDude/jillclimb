//@ check-fail
//@ diagnostic-span: 39..63
use jillclimb_environment::EvaluationTarget;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
pub fn take<H: HeapHost>(target: EvaluationTarget, budget: &Budget,
    heap: &mut Heap<H>) -> Result<(), Fault<H::Error>> {
    let owner = heap.scope_owner(budget)?;
    let current = heap.current_results(budget)?;
    let _ = owner;
    let _ = target.into_promise::<()>(budget, owner.results());
    //~^ ERROR E0308
    Ok(())
}
