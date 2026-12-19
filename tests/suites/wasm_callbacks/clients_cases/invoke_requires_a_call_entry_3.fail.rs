//@ check-fail
//@ diagnostic-span: 15..32
use willclimb::{CallEntry, Extern, FuncAddr, Host, Store};
pub async fn call<H: Host>(s: &mut Store<'_, H>, entry: CallEntry, _raw: FuncAddr, _e: Extern) {
    let _ = s.invoke(entry, &[]).await;
    let _ = s.begin_invoke(_raw, &[]).await;
    //~^ ERROR E0308
}
