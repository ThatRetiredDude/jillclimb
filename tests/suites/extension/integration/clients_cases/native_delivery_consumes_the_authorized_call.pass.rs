//@ check-pass
use jillclimb::{ExtensionHost, HostCall, HostResult, NativeResult};
fn deliver<H: ExtensionHost>(call: HostCall<'_, H>, result: NativeResult)
    -> Option<HostResult<'_, H>> {
        Some(call.native()?.finish(result))
}
