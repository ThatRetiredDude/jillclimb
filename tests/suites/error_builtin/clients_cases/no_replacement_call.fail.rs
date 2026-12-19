//@ check-fail
//@ diagnostic-span: 10..52
use jillclimb_error_builtin::{Resume, resume};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_call::Call;
pub fn reply<H: HeapHost>(host: &H, budget: &mut Budget, heap: &mut Heap<H>,
                          next: Resume, other: Call<'_>) {
    drop(resume(host, budget, heap, next, other, Ok(other.receiver)));
    //~^ ERROR E0061
}
