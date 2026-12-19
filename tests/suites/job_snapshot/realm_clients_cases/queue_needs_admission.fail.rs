//@ check-fail
//@ diagnostic-span: 34..60
use jillclimb_heap::{Heap, HeapHost, AsyncGenerator};
use jillclimb_jobs::RestoredRequests;
pub fn link<H:HeapHost>(heap:&mut Heap<H>,next:RestoredRequests, state:AsyncGenerator) {
    let _ = heap.restore_requests(next.into_queue(), state);
    //~^ ERROR E0308
}
