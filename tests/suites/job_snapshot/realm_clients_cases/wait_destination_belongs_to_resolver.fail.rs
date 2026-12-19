//@ check-fail
//@ diagnostic-span: 18..56
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::Waiter;
use jillclimb_value::ObjectId;

pub fn wait<H: HeapHost + BufferHost>(heap: &mut Heap<H>, host: &H, budget: &mut jillclimb_policy::Budget,
                                      buffers: &Buffers<H>, waiter: Waiter, _other: ObjectId) {
    let _ = heap.register_waiter(host, buffers, waiter);
    //~^ ERROR E0061
}
