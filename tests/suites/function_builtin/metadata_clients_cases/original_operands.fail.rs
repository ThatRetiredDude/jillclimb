//@ check-fail
//@ diagnostic-span: 38..49
use jillclimb_function_builtin::{Bind, resume_bind};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub fn reply<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    bind: Bind, frame: Call<'_>, result: Result<Value, Value>,
) {
    let tail = frame.args.get(1..).unwrap_or_default();
drop(resume_bind(host, budget, heap, frame, bind, result));
//~^ ERROR E0308
}
