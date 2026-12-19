//@ check-pass
use jillclimb_heap::{FreshPromise, Heap, HeapHost};
use jillclimb_jobs::Promise;
use jillclimb_policy::Budget;
pub fn issue<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, _copy: Promise
) {
    let _ = heap.create_promise(host, budget, FreshPromise::Pending, None);
}
