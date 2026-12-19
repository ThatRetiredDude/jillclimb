//@ check-fail
//@ diagnostic-span: 10..57
use jillclimb_string_regexp::{Resume, resume};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub fn reply<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    hook: Resume, frame: Call<'_>, result: Result<Value, Value>,
) {
    drop(resume(host, budget, heap, hook, frame, result));
    //~^ ERROR E0061
}
