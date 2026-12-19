//@ check-pass
use jillclimb_extension::{Completion, ExtensionHost, HostResult, LocalAlias};
fn alias<H: ExtensionHost>(request: LocalAlias<'_,H>) { let _ = HostResult::AliasLocalShared(request); }
