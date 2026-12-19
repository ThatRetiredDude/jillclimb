//@ check-fail
//@ diagnostic-span: 43..48
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_proxy_call::{Resume, resume};
use jillclimb_value::Value;
pub fn request<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, next: Resume, call: Call<'_>
) {
    drop(resume(host, budget, heap, next, call, Ok(Value::Undefined)));
    //~^ ERROR E0308
}
