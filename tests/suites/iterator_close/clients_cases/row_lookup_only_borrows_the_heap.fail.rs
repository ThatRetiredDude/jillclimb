//@ check-fail
//@ diagnostic-span: 9..30
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_close::CloseAll;
use jillclimb_policy::Budget;

pub fn walk<H: HeapHost>(host: &H, budget: &mut Budget, heap: &mut Heap<H>, close: CloseAll) {
    let _task = close.run(host, budget, heap, |view, _| {
        let _ = view.batch();
        //~^ ERROR E0596
        Ok(None)
    });
}
