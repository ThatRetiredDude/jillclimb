//@ check-fail
//@ diagnostic-span: 47..71
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use jillclimb_environment::{EnvironmentHost, EnvironmentSlot};

struct Request<T>(T);
impl<T> Future for Request<T> {
    type Output = Result<[EnvironmentSlot; 1], Infallible>;
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(Ok([EnvironmentSlot::default()]))
    }
}

struct Slots;
impl EnvironmentHost for Slots {
    type Error = Infallible;
    type EnvironmentBuffer = [EnvironmentSlot; 1];
    fn environment_buffer(&self, _: usize) -> Request<std::rc::Rc<()>> {
    //~^ ERROR E0277
        Request(Default::default())
    }
}
