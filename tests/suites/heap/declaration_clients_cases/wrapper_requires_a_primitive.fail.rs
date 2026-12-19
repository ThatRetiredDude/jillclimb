//@ check-fail
//@ diagnostic-span: 47..89
use jillclimb_heap::{HeapHost, OwnedHeap, WrapperData};
use jillclimb_policy::Budget;
use jillclimb_value::SymbolId;
pub fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, symbol: SymbolId
) {
    let _ = heap.create_wrapper(host, budget, jillclimb_heap::ObjectKind::Symbol(symbol), None);
    //~^ ERROR E0308
}
