//@ check-fail
//@ diagnostic-span: 71..93
use jillclimb_extension::{Completion, ExtensionHost, HostResult, SharedRequest};
fn response<H: ExtensionHost>(request: SharedRequest<'_,H>) { let _ = Completion::BindShared(request); }
//~^ ERROR E0599
