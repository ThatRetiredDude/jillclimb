//@ check-pass
use jillclimb_extension_snapshot::{Catalog, Modules};
use willclimb::{FuncAddr, Store};
pub async fn read<H: Modules>(s: &mut Store<'_, H>, a: &mut Catalog<'_, H>, words: &mut [jillclimb::Value]) {
    let args = a.arguments(s, words, FuncAddr(0)).await.unwrap();
    let _ = words.len();
    let _ = args.call().await;
}
