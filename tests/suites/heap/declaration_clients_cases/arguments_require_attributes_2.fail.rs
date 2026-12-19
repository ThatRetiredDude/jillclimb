//@ check-fail
//@ diagnostic-span: 9..36
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn create<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget) {
    if let Ok(args) = heap.arguments(host, budget) {
        let _ = budget.enter(host);
        //~^ ERROR E0499
        if let Ok((batch, _)) = args.finish(None) {
            batch.commit();
        }
        // reuse
    }
}
