//@ check-fail
//@ diagnostic-span: 5..70
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>, key: jillclimb_extension::MirrorKey) -> HostResult<'_,H> {
    let _ = call.protect_buffer(1, false); call.detach_mirror(1, key)
    //~^ ERROR E0599
}
