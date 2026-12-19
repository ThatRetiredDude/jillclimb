//@ check-pass
use jillclimb_extension::{ExtensionHost, LocalAlias};
fn edit<H: ExtensionHost>(mut alias: LocalAlias<'_, H>) { let _ = &mut alias; }
