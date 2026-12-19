//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.detach_mirror(2); call.detach_mirror(1)
    //~^ ERROR E0382
}
