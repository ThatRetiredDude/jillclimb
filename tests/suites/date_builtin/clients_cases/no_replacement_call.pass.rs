//@ check-pass
use jillclimb_call::Call;
use jillclimb_date_builtin::{Resume, resume};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub fn finish<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    next: Resume, call: Call<'_>, value: Value,
) {
    drop(resume(host, budget, heap, next, Ok(value)));
}
