//@ check-fail
//@ diagnostic-span: 21..35
use jillclimb_array_from::{Factory, Resume, AsyncResume};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::Value;

pub async fn example<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, call: Call<'_>,
    sync: Resume, parked: AsyncResume, result: Result<Value, Value>,
) {
    let mut factory = Factory::new(host, budget, heap, |_, _, _| Ok(false));
    let _ = factory.resume(parked, call.args, result).await;
    //~^ ERROR E0308
    let _ = factory.proceed(parked, result).await;
}
