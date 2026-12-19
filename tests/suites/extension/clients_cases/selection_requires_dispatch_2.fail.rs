//@ check-fail
//@ diagnostic-span: 5..68
use jillclimb_extension::{ExtensionHost, HostCall, HostResult};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_, H> {
    let _ = jillclimb_extension::apply::<H>; call.evaluate_script()
    //~^ ERROR E0603
}
