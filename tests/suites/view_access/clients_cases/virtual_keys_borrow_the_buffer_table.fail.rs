//@ check-fail
//@ diagnostic-span: 13..96
use jillclimb_buffers::{Buffers, BufferHost, BufferId};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub async fn fill<H: HeapHost + BufferHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, object: ObjectId,
    buffers: &mut Buffers<H>, backing: BufferId
) {
    let Ok((_, mut keys)) = heap.typed_keys(host, budget, object, buffers).await
    else { return };
    let _ = keys.next(host, budget, heap).await;
    let _ = buffers.detach(host, budget, backing); let _ = keys.next(host, budget, heap).await;
    //~^ ERROR E0502
}
