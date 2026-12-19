//@ check-fail
//@ diagnostic-span: 40..49
use jillclimb_string_call::{Resume, WorkResume, resume, resume_work};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn reply<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, registers: &mut [Value],
    ordinary: Resume, work: WorkResume, result: Result<Value, Value>,
) {
    let _ = resume(host, budget, heap, work, &[], result).await;
    //~^ ERROR E0308
    let _ = resume_work(host, budget, heap, registers, work, result).await;
}
