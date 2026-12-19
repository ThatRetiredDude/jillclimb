//@ check-fail
//@ diagnostic-span: 5..28
use jillclimb_extension::{ExtensionHost, Forwarded, HostCall, HostResult};
fn echo<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    call.return_argument(0)
    //~^ ERROR E0308
}
