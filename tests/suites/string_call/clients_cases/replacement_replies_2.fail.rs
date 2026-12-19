//@ check-fail
//@ diagnostic-span: 45..65
use jillclimb_string_call::{Resume, WorkResume, resume, resume_work};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn reply<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, registers: &mut [Value],
    ordinary: Resume, work: WorkResume, result: Result<Value, Value>,
) {
    let _ = resume(host, budget, heap, ordinary, &[], result).await;
    let _ = resume_work(host, budget, heap, registers, ordinary, result).await;
    //~^ ERROR E0308
}
