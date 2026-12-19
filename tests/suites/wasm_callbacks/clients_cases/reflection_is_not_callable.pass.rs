//@ check-pass
use willclimb::{Callback, Host, SignatureEntry, Store};
pub async fn reflect<H: Host>(s: &mut Store<'_, H>, call: &Callback) {
   let source = SignatureEntry::Callback(call);
   let _ = s.signature(source);
}
