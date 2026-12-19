//@ check-fail
//@ diagnostic-span: 13..32
use jillclimb_async_dispose::Resume;
use jillclimb_heap::{Heap, HeapHost};
pub fn settle<H: HeapHost>(mut state: Resume, heap: &Heap<H>) {
    let _ = heap.await_callbacks(state.callbacks());
    let _ = state.take_output();
    //~^ ERROR E0061
}
