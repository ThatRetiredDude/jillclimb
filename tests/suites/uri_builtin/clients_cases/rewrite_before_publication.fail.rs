//@ check-fail
//@ diagnostic-span: 9..22
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn write<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget) {
    let mut saved = None;
    let _ = heap.create_exact_string(host, budget, 1, |_, out, _| {
        let point = out.points().append('A'.into());
        saved = point;
        //~^ ERROR E0521
        Ok(())
    });
    let _ = saved;
}
