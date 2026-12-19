//@ check-fail
//@ diagnostic-span: 15..38
use willclimb::{GlobalEntry, Host, Store, TableEntry, HostValue};
pub async fn write<H: Host>(s: &mut Store<'_, H>, g: GlobalEntry, t: TableEntry, v: HostValue) {
    let _ = s.global_set(g.address(), v).await;
    //~^ ERROR E0308
    let _ = s.table_set(t, 0, v).await;
}
