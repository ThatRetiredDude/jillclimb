//@ check-fail
//@ diagnostic-span: 38..42
use jillclimb_extension_snapshot::{Catalog, Modules};
use jillclimb::{ExtensionHost, NativeCall};
use willclimb::Store;
pub fn install<'a, H: Modules, J: ExtensionHost>(
    catalog: Catalog<'a, H>, store: &Store<'a, H>, call: &mut NativeCall<'_, J>,
) {
    let bound = catalog.grant(store, call).unwrap();
    //~^ ERROR E0308
    let _ = bound.accepts(call);
}
