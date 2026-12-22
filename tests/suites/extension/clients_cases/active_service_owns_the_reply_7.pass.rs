//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, RealmIntrinsic};
fn save<T: 'static>(_: T) {}
fn service<H: ExtensionHost + 'static>(call: HostCall<'_,H>, key: jillclimb_extension::MirrorKey) {
    let reply = call.detach_mirror(0, key);
    drop(reply);
}
