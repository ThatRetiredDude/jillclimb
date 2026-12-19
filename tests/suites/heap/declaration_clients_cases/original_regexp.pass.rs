//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;

pub fn install<H: HeapHost>(heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget) {
    let _ = heap.install_regexp(host, budget, None);
}
