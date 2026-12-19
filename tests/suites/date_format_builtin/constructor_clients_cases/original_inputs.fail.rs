//@ check-fail
//@ diagnostic-span: 10..51
use jillclimb_call::Call;
use jillclimb_date_format_call::{Resume, resume};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;

pub fn enter<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, next: Resume, call: Call<'_>,
) {
    drop(resume(host, budget, heap, next, call, Ok(call.receiver)));
    //~^ ERROR E0061
}
