//@ check-fail
//@ diagnostic-span: 18..57
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::Promise;
use jillclimb_policy::Budget;
pub fn publish<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget,
                            source: Promise, other: Promise) {
    let _ = heap.edit_promise(host, budget, source.id());
    //~^ ERROR E0624
}
