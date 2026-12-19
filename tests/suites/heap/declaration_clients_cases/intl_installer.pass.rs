//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::SymbolId;

pub fn install<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, _other: SymbolId) {
    let _ = heap.install_intl(host, budget);
}
