//@ check-fail
//@ diagnostic-span: 18..36
use jillclimb_buffers::{BufferHost, BufferId, Publication};
use jillclimb_heap::{Heap, HeapHost};
pub async fn publish<H: BufferHost + HeapHost>(
    heap: &mut Heap<H>, pending: Publication<'_, H>, _id: BufferId
) {
    let _ = heap.publish_buffer(_id, None, None).await;
    //~^ ERROR E0308
    // next
}
