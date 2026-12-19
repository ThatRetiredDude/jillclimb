//@ check-fail
//@ diagnostic-span: 5..21
use jillclimb_extension_snapshot::{Catalog, Modules};
use willclimb::{FuncAddr, Store};
pub async fn read<H: Modules>(s: &mut Store<'_, H>, a: &mut Catalog<'_, H>, words: &mut [jillclimb::Value]) {
    let args = a.arguments(s, words, FuncAddr(0)).await.unwrap();
    words.reverse();
    //~^ ERROR E0502
    let _ = args.call().await;
}
