//@ check-fail
//@ diagnostic-span: 59..74
use jillclimb_extension::{ExtensionHost, LocalAlias};
fn edit<H: ExtensionHost>(mut alias: LocalAlias<'_, H>) { alias.next = 0; }
//~^ ERROR E0616
