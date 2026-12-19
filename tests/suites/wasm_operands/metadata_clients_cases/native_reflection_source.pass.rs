//@ check-pass
use jillclimb::{ExtensionHost, NativeCall};
use jillclimb_extension_metadata::Reflection;
use willclimb::{Host, Module, Store};
pub async fn reflect<H: Host, J: ExtensionHost>(module: &Module<H>, store: &mut Store<'_, H>, call: &mut NativeCall<'_, J>) {
    let _ = Reflection::Exports.read(module, store, call).await;
}
