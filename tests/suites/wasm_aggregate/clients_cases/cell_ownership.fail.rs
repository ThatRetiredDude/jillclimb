//@ check-fail
//@ diagnostic-span: 13..33
use willclimb::Host;
use willclimb_aggregate::Heap;

pub fn inspect<H: Host>(heap: &mut Heap<H>, task: &willclimb_task::Task<'_,H>) {
    let _ = heap.records.edit(0);
    //~^ ERROR E0616
}
