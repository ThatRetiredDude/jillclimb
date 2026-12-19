//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn write<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget) {
    let mut saved = None;
    let _ = heap.create_exact_string(host, budget, 1, |_, out, _| {
        let point = out.points().append('A'.into());
        saved = Some(point.is_some());
        Ok(())
    });
    let _ = saved;
}
