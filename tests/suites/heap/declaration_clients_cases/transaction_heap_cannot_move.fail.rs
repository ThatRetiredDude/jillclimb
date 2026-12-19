//@ check-fail
//@ diagnostic-span: 5..34
use jillclimb_heap::{Heap,HeapHost};
pub fn change<H: HeapHost>(heap: &mut Heap<H>, other: &mut Heap<H>) {
    let mut batch = heap.batch();
    let view: &mut Heap<H> = &mut batch;
    core::mem::swap(view, other);
    //~^ ERROR E0277
    drop(batch);
}
