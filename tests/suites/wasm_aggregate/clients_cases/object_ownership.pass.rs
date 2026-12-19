//@ check-pass
use willclimb::Host;
use willclimb_aggregate::Heap;

pub fn inspect<H: Host>(heap: &mut Heap<H>, task: &willclimb_task::Task<'_,H>) {
    let _ = heap.objects().get(task, 0);
}
