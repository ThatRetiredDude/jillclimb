//@ check-pass
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
pub fn read<H: HeapHost, T>(pending: PendingGetter<T>, heap: &Heap<H>) -> Option<T> {
    pending.enter(heap).ok()
}
