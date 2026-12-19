//@ check-fail
//@ diagnostic-span: 13..68
#![no_std]
use jillclimb_array_read::Resume;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};
pub async fn element<H: HeapHost>(
   host: &H, budget: &mut Budget, heap: &mut Heap<H>, resume: Resume,
   object: ObjectId, index: usize, value: Value
) {
    let _ = (object, index);
    let _ = resume.resume(host, budget, heap, object, index, value).await;
    //~^ ERROR E0061
}
