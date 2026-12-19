//@ check-pass
use jillclimb_extension::{HostCall, HostResult, ExtensionHost};
fn retire<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    call.detach_mirror(1)
}
