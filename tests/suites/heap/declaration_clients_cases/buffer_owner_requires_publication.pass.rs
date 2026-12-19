//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Publication};
use jillclimb_heap::{Heap, HeapHost};
pub async fn publish<H: BufferHost + HeapHost>(
    heap: &mut Heap<H>, pending: Publication<'_, H>, _id: BufferId
) {
    let _ = heap.publish_buffer(pending, None, None).await;
    // next
}
