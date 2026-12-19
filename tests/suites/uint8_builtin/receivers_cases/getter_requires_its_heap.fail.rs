//@ check-fail
//@ diagnostic-span: 5..24
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
pub fn read<H: HeapHost, T>(pending: PendingGetter<T>, heap: &Heap<H>) -> Option<T> {
    Some(pending.state)
    //~^ ERROR E0616
}
