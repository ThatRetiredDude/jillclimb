//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb_extension::{ExtensionHost, HostCall, RealmIntrinsic};
fn save<T: 'static>(_: T) {}
fn service<H: ExtensionHost + 'static>(call: HostCall<'_,H>) {
    let reply = call.function_intrinsic(0, RealmIntrinsic::Proxy).unwrap();
    save(reply);
    //~^ ERROR E0521
}
