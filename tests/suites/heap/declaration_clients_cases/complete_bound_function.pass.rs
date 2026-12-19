//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};

pub fn bind<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, target: ObjectId
) {
    if let Ok(id) = heap.create_bound_function(host, budget, target, None, Value::Null, &[])
        && let Ok(header) = heap.kind(id)
    {
        let _ = header;
    }
}
