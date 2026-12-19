//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap, WrapperData};
use jillclimb_policy::Budget;
use jillclimb_value::SymbolId;
pub fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, symbol: SymbolId
) {
    let _ = heap.create_wrapper(host, budget, WrapperData::Symbol(symbol), None);
}
