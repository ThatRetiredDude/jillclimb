//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_extension_charged_bytes::CustomSections;
use willclimb::{Host, Module, Store};
pub async fn scan<'s, H: Host>(store: &mut Store<'s, H>, other: &mut Store<'s, H>, module: &Module<H>) {
    let metadata = module.metadata().unwrap();
    let paid = CustomSections::new(store, &metadata).await.unwrap();
    core::mem::swap(store, other); let _ = paid.count();
    //~^ ERROR E0499
}
