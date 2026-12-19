//@ check-fail
//@ diagnostic-span: 14..33
use jillclimb::{ExtensionHost, HostCall, HostResult, NativeResult};
fn deliver<H: ExtensionHost>(call: HostCall<'_, H>, result: NativeResult)
    -> Option<HostResult<'_, H>> {
        Some(call.finish(result))
        //~^ ERROR E0599
}
