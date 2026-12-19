//@ check-fail
//@ diagnostic-span: 12..39
use willclimb::{Callback, Host, SignatureEntry, Store};
pub async fn reflect<H: Host>(s: &mut Store<'_, H>, call: &Callback) {
   let source = SignatureEntry::Callback(call);
   let _ = s.invoke(source, &[]).await;
   //~^ ERROR E0308
}
