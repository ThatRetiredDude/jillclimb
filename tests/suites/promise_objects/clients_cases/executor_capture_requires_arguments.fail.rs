//@ check-fail
//@ diagnostic-span: 66..96
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_value::Value;
fn capture<H: HeapHost>(heap: &mut Heap<H>, host: &H) {
    let _ = |budget, id| heap.capture_executor(host, budget, id, jillclimb_jobs::Capture::Empty, Value::Undefined);
    //~^ ERROR E0308
}
