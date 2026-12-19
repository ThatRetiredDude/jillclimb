//@ check-fail
//@ diagnostic-span: 5..38
use willclimb::{Error, Host, Value};
use willclimb_aggregate::{Heap, ObjectLayout};
use willclimb_task::Task;

pub fn append<H: Host>(heap: &mut Heap<H>, task: &mut Task<'_, H>, layout: &mut ObjectLayout<'_>) {
    let _ = &mut layout.fields; let _ = heap.append(task, layout, Error::InvalidState, |_, _| Ok::<_, Error>(Value::I32(7)));
    //~^ ERROR E0616
}
