//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_gc::Gc;
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
pub fn collect<H: HeapHost>(
    heap: &mut OwnedHeap<H>, _other: &mut OwnedHeap<H>,
    gc: &mut Gc<'_>, budget: &mut Budget
) {
    let Ok(trace) = heap.gc_roots(gc) else { return };
    core::mem::swap(heap, _other);
    //~^ ERROR E0499
    let _ = trace.compact(gc, budget);
}
