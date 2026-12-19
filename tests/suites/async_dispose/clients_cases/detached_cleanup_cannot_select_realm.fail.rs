//@ check-fail
//@ diagnostic-span: 13..37
use jillclimb_disposable_builtin::invoke;
use jillclimb_disposal::Method;
use jillclimb_heap::{Heap, HeapHost, ResourceCursor};
pub fn check<H: HeapHost>(heap: &mut Heap<H>, action: Method, cursor: ResourceCursor<Method>) {
    let _ = invoke(heap, action, ());
    //~^ ERROR E0061
    let _ = cursor.index();
}
