//@ check-fail
//@ diagnostic-span: 13..64
use jillclimb_builtin::{Resume, resume};
use jillclimb_call::Call;
use jillclimb_heap::Heap;
use jillclimb_policy::Budget;
use jillclimb_value::Value;

pub async fn client<H: jillclimb_builtin::BuiltinHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    next: Resume<'_>, call: Call<'_>, result: Result<Value, Value>,
) {
    let _ = call;
    let _ = resume(host, budget, heap, next, call.args, result).await;
    //~^ ERROR E0061
}
