//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::RequestResult;
pub fn reserve<H: HeapHost>(heap: &mut Heap<H>, result: RequestResult<'_>) {
    let _ = heap.reserve_request_result(result);
}
