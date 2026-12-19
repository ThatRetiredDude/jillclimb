//@ check-fail
//@ diagnostic-span: 9..37
use jillclimb_cursor::AsyncBody;
use jillclimb_heap::{Heap, HeapHost};
pub fn check<H: HeapHost>(mut body: AsyncBody, heap: &Heap<H>) {
    if let Ok(raw) = heap.await_callbacks(body.callbacks) {
        let _ = body.callbacks.owner;
        //~^ ERROR E0616
    }
}
