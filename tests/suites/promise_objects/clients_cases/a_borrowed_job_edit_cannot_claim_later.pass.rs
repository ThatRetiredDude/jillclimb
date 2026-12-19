//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::Resolver;
fn claim<H: HeapHost>(heap: &mut Heap<H>, host: &H, pair: Resolver) {
    let _ = |budget| heap.claim_promise(host, budget, pair);
}
