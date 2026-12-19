//@ check-fail
//@ diagnostic-span: 18..49
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;

pub fn install<H: HeapHost>(heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget) {
    let _ = heap.initialize_regexp(host, budget);
    //~^ ERROR E0599
}
