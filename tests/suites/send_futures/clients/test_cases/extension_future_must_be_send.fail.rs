//@ check-fail
//@ diagnostic-span: 48..77
use std::collections::TryReserveError;
use std::pin::Pin;
use std::task::{Context, Poll};

use jillclimb::{ExtensionHost, Host, HostDispatch, HostResult};

struct Services;
impl Host for Services {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool { false }
}
jillclimb_host::implement_storage!(Services);

struct Operation<'call,T>(T,std::marker::PhantomData<&'call ()>);
impl<'call,T> Future for Operation<'call,T> {
    type Output = Result<Option<HostResult<'call, Services>>, TryReserveError>;
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(Ok(None))
    }
}
impl ExtensionHost for Services {
    fn extension(_: HostDispatch<'_, Self>) -> Operation<'_,std::rc::Rc<()>> {
    //~^ ERROR E0277
        Operation(Default::default(),std::marker::PhantomData)
    }
}
