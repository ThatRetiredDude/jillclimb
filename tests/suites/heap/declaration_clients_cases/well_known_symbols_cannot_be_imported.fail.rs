//@ check-fail
//@ diagnostic-span: 32..78
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::SymbolId;
pub fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, _symbol: SymbolId
) {
    let _install = |name| heap.create_well_known(host, budget, name, _symbol);
    //~^ ERROR E0061
}
