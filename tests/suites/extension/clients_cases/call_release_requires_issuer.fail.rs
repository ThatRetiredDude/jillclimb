//@ check-fail
//@ diagnostic-span: 26..45
use jillclimb_extension::{ExtensionHost, HostCall, PromiseKeys};
use jillclimb_host_roots::Retain;

pub fn cancel<H: ExtensionHost>(call: &HostCall<'_, H>, keys: &PromiseKeys) {
    let _ = call.release(keys.resolve().id());
    //~^ ERROR E0308
}

pub fn cancel_root<E>(roots: &dyn Retain<E>, keys: &PromiseKeys) {
    let _ = roots.release(keys.reject());
}
