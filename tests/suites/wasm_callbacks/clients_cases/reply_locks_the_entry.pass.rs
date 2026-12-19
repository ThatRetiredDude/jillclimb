//@ check-pass
use willclimb::{Host, Store, Suspension};
pub async fn answer<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let reply = s.reply_to(call).unwrap();
    let _ = reply.resume(Ok(&[])).await;
}
