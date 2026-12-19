//@ check-fail
//@ diagnostic-span: 5..78
use jillclimb_extension_snapshot::{Catalog, Modules};
use jillclimb::{ExtensionHost, NativeCall};
use willclimb::Store;
pub fn install<'a, H: Modules, J: ExtensionHost>(
    catalog: Catalog<'a, H>, store: &Store<'a, H>, call: &mut NativeCall<'_, J>,
) {
    let bound = catalog.grant(store, call.installation().unwrap()).unwrap();
    let _ = catalog.grant(store, call.installation().unwrap()); let _ = bound.accepts(call);
    //~^ ERROR E0382
}
