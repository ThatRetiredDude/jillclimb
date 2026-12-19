//@ check-pass
use jillclimb_extension::{ExtensionHost, HostDispatch};
fn split<H: ExtensionHost>(live: HostDispatch<'_, H>) {
    let (_, _, call) = live.into_parts();
    let _ = call.grant();
}
