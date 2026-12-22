//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb_extension::{ExtensionHost, HostCall, RealmIntrinsic};
fn save<T: 'static>(_: T) {}
fn service<H: ExtensionHost + 'static>(call: HostCall<'_,H>, key: jillclimb_extension::MirrorKey) {
    let reply = call.detach_mirror(0, key);
    save(reply);
    //~^ ERROR E0521
}
