//@ check-pass
use jillclimb_heap::{Heap, HeapHost, AsyncGenerator};
use jillclimb_jobs::RestoredRequests;
pub fn link<H:HeapHost>(heap:&mut Heap<H>,next:RestoredRequests, state:AsyncGenerator) {
    let _ = heap.restore_requests(next, state);
}
