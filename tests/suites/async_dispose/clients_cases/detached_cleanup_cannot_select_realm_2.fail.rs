//@ check-fail
//@ diagnostic-span: 13..30
use jillclimb_disposable_builtin::invoke;
use jillclimb_disposal::Method;
use jillclimb_heap::{Heap, HeapHost, ResourceCursor};
pub fn check<H: HeapHost>(heap: &mut Heap<H>, action: Method, cursor: ResourceCursor<Method>) {
    let _ = invoke(action, ());
    let _ = cursor.read(heap);
    //~^ ERROR E0599
}
