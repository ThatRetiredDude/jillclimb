//@ check-pass
#![no_std]
use jillclimb_call::CallStep;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
pub async fn property<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, receiver: &mut Receiver, key: &[u16]
) -> Result<CallStep<()>, Fault<H::Error>> {
    receiver.get(host, budget, heap, key).await
}
