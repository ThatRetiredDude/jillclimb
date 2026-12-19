//@ check-fail
//@ diagnostic-span: 9..96
use jillclimb::{ExtensionHost, HostCall, HostResult, NativeResult};
fn deliver<H: ExtensionHost>(call: HostCall<'_, H>, result: NativeResult)
    -> Option<HostResult<'_, H>> {
        let native = call.native()?; let _ = native.finish(result); Some(native.finish(result))
        //~^ ERROR E0382
}
