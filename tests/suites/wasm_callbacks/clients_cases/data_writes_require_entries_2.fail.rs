//@ check-fail
//@ diagnostic-span: 15..37
use willclimb::{GlobalEntry, Host, Store, TableEntry, HostValue};
pub async fn write<H: Host>(s: &mut Store<'_, H>, g: GlobalEntry, t: TableEntry, v: HostValue) {
    let _ = s.global_set(g, v).await;
    let _ = s.table_set(t.address(), 0, v).await;
    //~^ ERROR E0308
}
