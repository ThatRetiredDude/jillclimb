//@ check-pass
use jillclimb_extension_charged_bytes::all_imports;
use willclimb::{Host, Module, Store};
pub async fn inspect<H: Host>(store: &mut Store<'_, H>, module: &Module<H>) {
    let mut saved = None;
    let _ = all_imports(store, &module.metadata().unwrap(), |paid| {
        saved = Some(paid.into_parts().1.module.len);
        Ok(true)
    }).await;
}
