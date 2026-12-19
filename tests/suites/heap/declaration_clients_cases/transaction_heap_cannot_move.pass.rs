//@ check-pass
use jillclimb_heap::{Heap,HeapHost};
pub fn change<H: HeapHost>(heap: &mut Heap<H>, other: &mut Heap<H>) {
    let mut batch = heap.batch();
    let view: &mut Heap<H> = &mut batch;
    // edit
    drop(batch);
}
