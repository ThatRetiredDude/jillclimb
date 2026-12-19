//@ check-fail
//@ diagnostic-span: 5..79
use jillclimb_extension::{ExtensionHost, HostCall, HostResult};
fn alias<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.alias_local_shared(None, 1); call.alias_local_shared(None, 0)
    //~^ ERROR E0382
}
