//@ check-pass
use jillclimb_extension_snapshot::{Catalog, Grant, Modules};
use jillclimb::{ExtensionHost, NativeCall};
pub fn select<H: Modules, J: ExtensionHost>(
    a: &mut Catalog<'_, H, Grant>, _g: Grant, call: &NativeCall<'_, J>,
) {
    let _ = a.accepts(call);
}
