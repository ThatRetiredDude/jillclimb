//@ check-fail
//@ diagnostic-span: 5..18
use jillclimb_extension_snapshot::{Catalog, Grant, Modules};
use jillclimb::{ExtensionHost, NativeCall};
pub fn select<H: Modules, J: ExtensionHost>(
    a: &mut Catalog<'_, H, Grant>, _g: Grant, call: &NativeCall<'_, J>,
) {
    a.grant = _g;
    //~^ ERROR E0616
}
