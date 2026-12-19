//@ check-fail
//@ diagnostic-span: 33..34
use jillclimb_extension_snapshot::{Catalog, Modules};
use willclimb::{FuncAddr, Store};
pub async fn read<H: Modules>(s: &mut Store<'_, H>, a: &mut Catalog<'_, H>) {
    let _ = a.arguments(s, &[], 0).await;
    //~^ ERROR E0308
}
