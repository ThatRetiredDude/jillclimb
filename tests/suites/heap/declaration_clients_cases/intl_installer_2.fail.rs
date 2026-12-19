//@ check-fail
//@ diagnostic-span: 18..106
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::SymbolId;

pub fn install<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, _other: SymbolId) {
    let _ = heap.insert_object(host, budget, jillclimb_heap::ObjectKind::Intl { fallback: _other }, None);
    //~^ ERROR E0624
}
