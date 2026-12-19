//@ check-fail
//@ diagnostic-span: 18..52
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::RequestResult;
pub fn reserve<H: HeapHost>(heap: &mut Heap<H>, result: RequestResult<'_>) {
    let _ = heap.reserve_result(result.callbacks());
    //~^ ERROR E0624
}
