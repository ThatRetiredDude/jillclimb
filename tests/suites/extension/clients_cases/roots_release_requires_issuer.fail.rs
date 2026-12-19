//@ check-fail
//@ diagnostic-span: 27..45
use jillclimb_extension::{ExtensionHost, HostCall, PromiseKeys};
use jillclimb_host_roots::Retain;

pub fn cancel<H: ExtensionHost>(call: &HostCall<'_, H>, keys: &PromiseKeys) {
    let _ = call.release(keys.resolve());
}

pub fn cancel_root<E>(roots: &dyn Retain<E>, keys: &PromiseKeys) {
    let _ = roots.release(keys.reject().id());
    //~^ ERROR E0308
}
