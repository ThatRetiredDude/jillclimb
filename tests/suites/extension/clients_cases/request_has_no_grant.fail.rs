//@ check-fail
//@ diagnostic-span: 65..89
use jillclimb_extension::{ExtensionHost, SharedRequest};
fn operation<H: ExtensionHost>(request: SharedRequest<'_, H>) { let _ = request.apply(); }
//~^ ERROR E0599
