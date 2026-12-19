//@ check-fail
//@ diagnostic-span: 33..73
use jillclimb::{ExtensionHost, NativeCall};
use jillclimb_extension_metadata::Reflection;
use willclimb::{Host, Module, Store};
pub async fn reflect<H: Host, J: ExtensionHost>(module: &Module<H>, store: &mut Store<'_, H>, call: &mut NativeCall<'_, J>) {
    let _ = Reflection::Exports.read(*module.metadata().unwrap().view(), store, call).await;
    //~^ ERROR E0308
}
