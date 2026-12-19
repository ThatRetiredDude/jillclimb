//@ check-pass
use willclimb::{Error, Host, Value};
use willclimb_aggregate::{Heap, ObjectLayout};
use willclimb_task::Task;

pub fn append<H: Host>(heap: &mut Heap<H>, task: &mut Task<'_, H>, layout: &mut ObjectLayout<'_>) {
    let _ = heap.append(task, layout, Error::InvalidState, |_, _| Ok::<_, Error>(Value::I32(7)));
}
