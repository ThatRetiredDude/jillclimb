//@ check-pass
use jillclimb_extension::{ExtensionHost, SharedRequest};
fn operation<H: ExtensionHost>(request: SharedRequest<'_, H>) { let _ = request; }
