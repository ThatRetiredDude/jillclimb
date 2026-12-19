//@ check-fail
//@ diagnostic-span: 19..60
use jillclimb_extension_metadata::{Query, query};
use willclimb::{Host, Module, Store};
pub async fn inspect<H: Host>(store: &mut Store<'_, H>, module: &Module<H>) {
    let _ = query(store, module.metadata().unwrap().view(), Query::CustomCount, &[]).await;
    //~^ ERROR E0308
}
