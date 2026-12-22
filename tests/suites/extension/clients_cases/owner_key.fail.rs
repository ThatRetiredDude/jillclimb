//@ check-fail
//@ diagnostic-span: 27..28
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, MirrorKey};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>, key: MirrorKey) -> HostResult<'_, H> {
    call.detach_mirror(0, 0)
    //~^ ERROR E0308
}
