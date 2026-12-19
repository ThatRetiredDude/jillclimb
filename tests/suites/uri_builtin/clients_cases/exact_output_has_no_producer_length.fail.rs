//@ check-fail
//@ diagnostic-span: 9..14
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
pub fn write<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget) {
    let _ = heap.create_exact_string(host, budget, 1, |_, out, _| {
        out.push(65).map_err(Fault::widen)?;
        Ok(1)
        //~^ ERROR E0308
    });
}
