//@ check-fail
//@ diagnostic-span: 13..69
use jillclimb_bigint_store::{BigInts, BigIntHost};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_temporal_builtin::{Resume, resume};
use jillclimb_value::Value;

pub async fn client<H: HeapHost + BigIntHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, ints: &mut BigInts<H>,
    next: Resume, call: Call<'_>, result: Result<Value, Value>,
) {
    let _ = call.receiver;
    let _ = resume(host, budget, heap, ints, next, call.args, result).await;
    //~^ ERROR E0061
}
