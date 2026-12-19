//@ check-fail
//@ diagnostic-span: 5..43
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_proxy_keys::{Resume, prepare};
use jillclimb_value::Value;
pub fn finish<H: HeapHost>(host: &H, heap: &mut Heap<H>, budget: &mut Budget,
    peer: &mut Heap<H>, next: Resume, result: Result<Value, Value>) {
    let reply = prepare(host, budget, heap, next, result);
    let _ = &mut *heap; drop(reply.run());
    //~^ ERROR E0499
    let _ = (&mut *heap, peer);
}
