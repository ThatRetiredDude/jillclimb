//@ check-fail
//@ diagnostic-span: 29..47
use jillclimb_heap::{Heap, HeapHost, PendingGetter, RequestOwner};
use jillclimb_jobs::{JobHost, Jobs, Function};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn call<H: HeapHost + JobHost<RequestOwner = RequestOwner>>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, jobs: &mut Jobs<H>,
    id: PendingGetter<ObjectId>, record: Function, call: jillclimb_call::Call<'_>
) {
    let _ = record;
    let _ = jillclimb_promise_builtin::invoke(
        host, budget, heap, jobs, record, call, |_,_,_| Ok(false));
        //~^ ERROR E0308
}
