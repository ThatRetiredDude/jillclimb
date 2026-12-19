//@ check-fail
//@ diagnostic-span: 9..59
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn render<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, _peer: &mut Budget
) {
    let _ = heap.create_string(host, budget, 0, |_, _, payer| {
        core::mem::swap(payer, _peer); payer.check(host)?;
        //~^ ERROR E0277
        Ok(0)
    });
}
