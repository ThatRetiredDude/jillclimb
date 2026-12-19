//@ check-fail
//@ diagnostic-span: 13..28
use jillclimb_extension_snapshot::{Catalog, Modules};
use willclimb::{Store, FuncAddr};
pub async fn read<H: Modules>(s: &mut Store<'_, H>, peer: &mut Store<'_, H>, a: &mut Catalog<'_, H>, b: &mut Catalog<'_, H>) {
    let args = a.arguments(s, &[], FuncAddr(0)).await.unwrap();
    let _ = b.arguments(peer, &[], FuncAddr(0)).await;
    let _ = args.call(peer).await;
    //~^ ERROR E0061
}
