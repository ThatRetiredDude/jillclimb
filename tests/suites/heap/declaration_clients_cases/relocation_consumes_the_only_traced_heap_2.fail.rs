//@ check-fail
//@ diagnostic-span: 5..55
use jillclimb_gc::Gc;
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
pub fn collect<H: HeapHost>(
    heap: &mut OwnedHeap<H>, _other: &mut OwnedHeap<H>,
    gc: &mut Gc<'_>, budget: &mut Budget
) {
    let Ok(trace) = heap.gc_roots(gc) else { return };
    let _ = _other.gc_compact(gc, budget, &mut false);
    //~^ ERROR E0624
    let _ = trace.compact(gc, budget);
}
