//@ check-fail
//@ diagnostic-span: 22..103
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::Resolver;
fn claim<H: HeapHost>(heap: &mut Heap<H>, host: &H, pair: Resolver) {
    let _ = |budget| heap.edit_promise(host, budget, pair.promise()).and_then(|edit| edit.claim(pair));
    //~^ ERROR E0624
}
