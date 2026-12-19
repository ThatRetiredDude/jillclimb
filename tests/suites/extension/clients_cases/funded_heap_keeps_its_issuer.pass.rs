//@ check-pass
use jillclimb_heap::{FundedHeap, HeapHost};
fn retag<H: HeapHost>(heap: &mut FundedHeap<'_, H>, other: &FundedHeap<'_, H>) {
    let _ = other.account();
}
