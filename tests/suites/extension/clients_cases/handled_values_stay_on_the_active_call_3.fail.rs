//@ check-fail
//@ diagnostic-span: 5..39
use jillclimb_extension::{ExtensionHost, Forwarded, HostCall, HostResult};
fn echo<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    HostResult::Throw(call.receiver())
    //~^ ERROR E0308
}
