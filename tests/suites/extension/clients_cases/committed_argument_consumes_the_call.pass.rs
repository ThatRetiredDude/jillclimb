//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall};
pub fn commit<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.return_committed_argument(0);
}
