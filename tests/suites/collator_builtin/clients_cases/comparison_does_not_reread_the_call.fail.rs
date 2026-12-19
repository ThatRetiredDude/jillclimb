//@ check-fail
//@ diagnostic-span: 13..59
use jillclimb_collator_builtin::{Resume, resume};
use jillclimb_call::Call;
use jillclimb_heap::Heap;
use jillclimb_policy::Budget;
use jillclimb_value::Value;

pub async fn client<H: jillclimb_heap::HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    next: Resume, call: Call<'_>, result: Result<Value, Value>,
) {
    let _ = call;
    let _ = resume(host, budget, heap, next, call, result).await;
    //~^ ERROR E0061
}
