//@ check-fail
//@ diagnostic-span: 5..89
use jillclimb_extension::{ExtensionHost, HostCall, HostResult};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_, H> {
    let _: Option<jillclimb_extension::SharedCall<'_, H>> = None; call.evaluate_script()
    //~^ ERROR E0603
}
