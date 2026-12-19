//@ check-fail
//@ diagnostic-span: 5..19
use jillclimb_heap::{FundedHeap, HeapHost};
fn retag<H: HeapHost>(heap: &mut FundedHeap<'_, H>, other: &FundedHeap<'_, H>) {
    heap.account = other.account();
    //~^ ERROR E0616
}
