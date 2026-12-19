//@ check-fail
//@ diagnostic-span: 17..35
use jillclimb_async_dispose::Step;
use jillclimb_heap::{Heap, HeapHost};
pub fn inspect<H: HeapHost>(heap: &Heap<H>, step: Step) {
    if let Step::Settle(owner, _) = step {
        let _ = owner.settlement();
        //~^ ERROR E0061
    }
}
