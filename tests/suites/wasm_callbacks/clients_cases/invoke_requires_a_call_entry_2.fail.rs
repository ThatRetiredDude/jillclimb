//@ check-fail
//@ diagnostic-span: 14..26
use willclimb::{CallEntry, Extern, FuncAddr, Host, Store};
pub async fn call<H: Host>(s: &mut Store<'_, H>, entry: CallEntry, _raw: FuncAddr, _e: Extern) {
    let _ = s.invoke(_raw, &[]).await;
    //~^ ERROR E0308
    let _ = s.begin_invoke(entry, &[]).await;
}
