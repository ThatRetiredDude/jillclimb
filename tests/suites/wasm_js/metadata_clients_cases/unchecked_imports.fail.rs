//@ check-fail
//@ diagnostic-span: 32..67
use jillclimb_extension_charged_bytes::all_imports;
use willclimb::{Host, Module, Store};
pub async fn inspect<H: Host>(store: &mut Store<'_, H>, module: &Module<H>) {
    let _ = all_imports(store, &*module.metadata().unwrap().view(), |_| Ok(true)).await;
    //~^ ERROR E0308
}
