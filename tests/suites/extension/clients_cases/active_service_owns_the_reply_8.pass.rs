//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, RealmIntrinsic};
fn save<T: 'static>(_: T) {}
fn service<H: ExtensionHost + 'static>(call: HostCall<'_,H>) {
    let reply = call.alias_local_shared(Some(0),1);
    drop(reply);
}
