//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb::{ExtensionHost, IsolatedShared, SharedId,HostResult};
fn save<T:'static>(_:T) {}
fn offer<H:ExtensionHost+'static>(buffer:IsolatedShared<'_,H>) {
    let reply=HostResult::BindShared(buffer.bind(SharedId::new(1)));
    save(reply);
    //~^ ERROR E0521
}
