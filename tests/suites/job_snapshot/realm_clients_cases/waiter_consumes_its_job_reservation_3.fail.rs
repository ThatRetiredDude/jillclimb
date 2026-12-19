//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::Waiter;
use jillclimb_policy::{Reservation, live};

pub fn stage<H: HeapHost + BufferHost>(heap: &mut Heap<H>, host: &H,
        jobs: Reservation<'_, live::Jobs>, buffers: &Buffers<H>, waiter: Waiter,
        id: jillclimb_value::ObjectId, _memory: Reservation<'_, live::MemoryBytes>) {
    let batch = heap.batch();
    let wait = batch.publish_waiter(host, jobs, buffers, waiter, id, None);
    drop(wait); batch.commit();
    //~^ ERROR E0382
}
