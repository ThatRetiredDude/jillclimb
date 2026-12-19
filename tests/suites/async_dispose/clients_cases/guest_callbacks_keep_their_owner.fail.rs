//@ check-fail
//@ diagnostic-span: 9..29
use jillclimb_cursor::AsyncBody;
use jillclimb_heap::{Heap, HeapHost};
pub fn check<H: HeapHost>(mut body: AsyncBody, heap: &Heap<H>) {
    if let Ok(raw) = heap.await_callbacks(body.callbacks) {
        body.callbacks = raw;
        //~^ ERROR E0308
    }
}
