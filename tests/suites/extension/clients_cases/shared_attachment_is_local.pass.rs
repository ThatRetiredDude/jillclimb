//@ check-pass
use jillclimb_extension::{Completion, ExtensionHost, HostResult, SharedRequest};
fn response<H: ExtensionHost>(request: SharedRequest<'_,H>) { let _ = HostResult::BindShared(request); }
