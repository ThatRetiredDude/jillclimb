//@ check-pass
#![no_std]
use jillclimb_array_read as read;
use jillclimb_call::CallStep;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::ObjectId;
pub async fn element<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, object: ObjectId, index: usize
) -> Result<CallStep<()>, Fault<H::Error>> {
    read::get(host, budget, heap, &mut object.into(), index).await
}
