//@ check-fail
//@ diagnostic-span: 65..93
use jillclimb_extension::{Completion, ExtensionHost, HostResult, LocalAlias};
fn alias<H: ExtensionHost>(request: LocalAlias<'_,H>) { let _ = Completion::AliasLocalShared(request); }
//~^ ERROR E0599
