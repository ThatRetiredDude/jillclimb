//@ check-pass
use jillclimb_extension::{ExtensionHost, ExtensionId, HostCall};
async fn forward<H: ExtensionHost>(other: &H, id: ExtensionId, call: HostCall<'_, H>) {
    let _ = call.grant();
}
