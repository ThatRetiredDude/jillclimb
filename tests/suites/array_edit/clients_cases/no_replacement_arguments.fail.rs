//@ check-fail
//@ diagnostic-span: 10..56
use jillclimb_array_edit::{Resume, resume};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub fn finish<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    next: Resume, _call: Call<'_>, value: Value,
) {
    drop(resume(host, budget, heap, next, _call, value));
    //~^ ERROR E0061
}
