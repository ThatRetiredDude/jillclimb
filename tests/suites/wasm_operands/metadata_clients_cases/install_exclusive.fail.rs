//@ check-fail
//@ diagnostic-span: 38..120
use jillclimb_extension_snapshot::{Catalog, Modules};
use jillclimb::{ExtensionHost, NativeCall};
use willclimb::Store;
pub fn install<'a, H: Modules, J: ExtensionHost>(
    catalog: Catalog<'a, H>, store: &Store<'a, H>, call: &mut NativeCall<'_, J>,
) {
    let bound = catalog.grant(store, { let proof = call.installation().unwrap(); let _ = call.prepare_callee(); proof }).unwrap();
    //~^ ERROR E0499
    let _ = bound.accepts(call);
}
