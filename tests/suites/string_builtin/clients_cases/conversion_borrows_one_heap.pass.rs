//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_string_builtin::CodeNumbers;

pub fn replace<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut OwnedHeap<H>, next: OwnedHeap<H>,
) {
    let Ok(cache) = CodeNumbers::new(host, budget, heap) else { return };
    drop(cache); *heap = next;
}
