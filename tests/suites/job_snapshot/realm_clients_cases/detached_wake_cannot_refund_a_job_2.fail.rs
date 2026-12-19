//@ check-fail
//@ diagnostic-span: 5..132
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_jobs::{Promise, Resolver, Waiter};
use jillclimb_policy::Budget;
pub fn wake<H:HeapHost+jillclimb_buffers::BufferHost>(host:&H,budget:&mut Budget,heap:&mut Heap<H>,
                        buffers:&jillclimb_buffers::Buffers<H>,
                        mut copy:Promise,pair:Resolver,waiter:Waiter) {
    if let Ok(w) = heap.prepare_wake(host, budget, buffers, pair.promise(), waiter) { let _ = heap.batch(); let _ = w.isolated(); }
    //~^ ERROR E0499
}
