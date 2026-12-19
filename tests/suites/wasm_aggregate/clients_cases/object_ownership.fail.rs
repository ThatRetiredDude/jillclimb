//@ check-fail
//@ diagnostic-span: 13..32
use willclimb::Host;
use willclimb_aggregate::Heap;

pub fn inspect<H: Host>(heap: &mut Heap<H>, task: &willclimb_task::Task<'_,H>) {
    let _ = heap.objects().edit(task, 0);
    //~^ ERROR E0599
}
