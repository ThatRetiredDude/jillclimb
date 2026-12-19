//@ check-fail
//@ diagnostic-span: 43..48
use jillclimb_array_builtin::{Resume, resume};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub fn reply<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    next: Resume, frame: Call<'_>, result: Result<Value, Value>,
) {
    drop(resume(host, budget, heap, next, frame, result));
    //~^ ERROR E0308
}
