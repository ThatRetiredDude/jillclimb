//@ check-fail
//@ diagnostic-span: 13..53
#![no_std]
use jillclimb_array_read::Resume;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn element<H: HeapHost>(
   host: &H, budget: &mut Budget, heap: &mut Heap<H>, resume: Resume<Receiver>,
   slot: &mut Receiver, value: Value
) {
    let _ = resume.resume(host, budget, heap, value).await;
    //~^ ERROR E0061
}
