//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_extension::{ExtensionHost, HostCall};
fn inspect<'a, H: ExtensionHost>(a: &mut HostCall<'a, H>, b: &mut HostCall<'a, H>) {
    let Ok(Some(bytes)) = a.prepare_write(0) else { return };
    core::mem::swap(a, b);
    //~^ ERROR E0499
    bytes.into_mut().fill(0);
}
