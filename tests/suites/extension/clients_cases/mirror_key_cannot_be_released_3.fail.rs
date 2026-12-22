//@ check-fail
//@ diagnostic-span: 5..67
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>, key: jillclimb_extension::MirrorKey) -> HostResult<'_,H> {
    let _ = call.detach_mirror(2, key); call.detach_mirror(1, key)
    //~^ ERROR E0382
}
