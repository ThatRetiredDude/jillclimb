//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, Immediate};
pub fn commit<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.return_committed(Immediate::Number(0.0));
}
