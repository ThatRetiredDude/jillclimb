//@ check-fail
//@ diagnostic-span: 5..40
use jillclimb_extension::{ExtensionHost, Forwarded, HostCall, HostResult};
fn echo<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    HostResult::Return(call.receiver())
    //~^ ERROR E0308
}
