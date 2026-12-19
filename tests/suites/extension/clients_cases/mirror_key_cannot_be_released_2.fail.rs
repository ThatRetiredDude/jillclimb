//@ check-fail
//@ diagnostic-span: 5..65
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.protect_buffer(1, false); call.detach_mirror(1)
    //~^ ERROR E0599
}
