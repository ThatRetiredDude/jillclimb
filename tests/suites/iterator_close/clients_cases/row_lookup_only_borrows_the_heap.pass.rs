//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_close::CloseAll;
use jillclimb_policy::Budget;

pub fn walk<H: HeapHost>(host: &H, budget: &mut Budget, heap: &mut Heap<H>, close: CloseAll) {
    let _task = close.run(host, budget, heap, |view, _| {
        let _ = view.slot_count();
        Ok(None)
    });
}
