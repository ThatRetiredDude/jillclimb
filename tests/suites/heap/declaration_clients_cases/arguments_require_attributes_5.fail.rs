//@ check-fail
//@ diagnostic-span: 9..35
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn create<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget) {
    if let Ok(args) = heap.arguments(host, budget) {
        // edit
        if let Ok((batch, _)) = args.finish(None) {
            batch.commit();
        }
        let _ = args.finish(None);
        //~^ ERROR E0382
    }
}
