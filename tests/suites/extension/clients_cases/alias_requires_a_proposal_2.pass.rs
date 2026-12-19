//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, HostResult};
fn alias<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    call.alias_local_shared(None, 0)
}
