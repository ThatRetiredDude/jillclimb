//@ check-fail
//@ diagnostic-span: 43..67
use jillclimb_access_vm::{Resolved, Resume, resume_resolved};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;

pub async fn client<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    pending: Resume, resolved: Resolved, value: Value,
) {
    let _ = (pending, resolved);
    let _ = resume_resolved(host, budget, heap, pending, Ok(value)).await;
    //~^ ERROR E0308
}
