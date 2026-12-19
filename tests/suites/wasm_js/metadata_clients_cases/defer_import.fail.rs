//@ check-fail
//@ diagnostic-span: 9..27
use jillclimb_extension_charged_bytes::all_imports;
use willclimb::{Host, Module, Store};
pub async fn inspect<H: Host>(store: &mut Store<'_, H>, module: &Module<H>) {
    let mut saved = None;
    let _ = all_imports(store, &module.metadata().unwrap(), |paid| {
        saved = Some(paid);
        //~^ ERROR E0521
        Ok(true)
    }).await;
}
