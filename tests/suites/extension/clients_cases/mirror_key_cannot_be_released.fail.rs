//@ check-fail
//@ diagnostic-span: 5..37
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>, key: jillclimb_extension::MirrorKey) -> HostResult<'_,H> {
    HostResult::DetachMirror(1usize)
    //~^ ERROR E0308
}
