//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_async_dispose::Resume;
use jillclimb_heap::{Heap, HeapHost};
pub fn settle<H: HeapHost>(mut state: Resume, heap: &Heap<H>) {
    let _ = state.output;
    //~^ ERROR E0616
    let _ = state.take_output(heap);
}
