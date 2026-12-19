//@ check-fail
//@ diagnostic-span: 13..78
use jillclimb_async_iterator_dispose::{Resume, invoke};
use jillclimb_call::{Call, Request};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn client<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    state: Resume, call: Call<'_>, result: Result<Value, Value>,
) {
    let _ = call;
    let _ = invoke(host, budget, heap, call.receiver, Some((&state, result))).await;
    //~^ ERROR E0061
}
