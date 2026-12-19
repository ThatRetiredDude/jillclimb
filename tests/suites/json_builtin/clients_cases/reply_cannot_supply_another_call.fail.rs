//@ check-fail
//@ diagnostic-span: 10..64
use jillclimb_json_builtin::{JsonHost, Resume, Work, resume};
use jillclimb_heap::Heap;
use jillclimb_policy::Budget;
use jillclimb_call::Call;
use jillclimb_value::Value;
pub fn reply<H: JsonHost>(host: &H, budget: &mut Budget, heap: &mut Heap<H>,
        work: &mut Work<H>, saved: Resume, _peer: Call<'_>, result: Result<Value,Value>) {
    drop(resume(host, budget, heap, work, saved, _peer, result));
    //~^ ERROR E0061
}
