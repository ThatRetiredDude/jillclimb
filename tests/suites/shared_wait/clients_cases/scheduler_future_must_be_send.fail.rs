//@ check-fail
//@ diagnostic-span: 61..90
use std::collections::TryReserveError;
use std::pin::Pin;
use std::task::{Context, Poll};
use jillclimb::{BufferHost, BufferSlot, Host, WaitSignal};

struct Scheduler;
impl Host for Scheduler {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool { false }
}
struct Subscription<T>(T);
impl<T> Future for Subscription<T> {
    type Output = Result<Option<()>, TryReserveError>;
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(Ok(Some(())))
    }
}
impl BufferHost for Scheduler {
    type BufferBytes = Vec<u8>;
    type BufferSlots = Vec<BufferSlot<Self::BufferBytes>>;
    async fn buffer_bytes(&self, n: usize) -> Result<Self::BufferBytes, TryReserveError> {
        jillclimb_host::storage(n)
    }
    async fn buffer_slots(&self, n: usize) -> Result<Self::BufferSlots, TryReserveError> {
        jillclimb_host::storage(n)
    }
    fn suspend(&self, _: WaitSignal<'_>, _: Option<i64>) -> Subscription<std::rc::Rc<()>> {
    //~^ ERROR E0277
        Subscription(Default::default())
    }
}
