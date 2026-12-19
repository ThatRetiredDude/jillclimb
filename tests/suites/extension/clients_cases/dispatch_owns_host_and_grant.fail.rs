//@ check-fail
//@ diagnostic-span: 13..48
use jillclimb_extension::{ExtensionHost, ExtensionId, HostCall};
async fn forward<H: ExtensionHost>(other: &H, id: ExtensionId, call: HostCall<'_, H>) {
    let _ = H::extension(other, id, call).await;
    //~^ ERROR E0061
}
