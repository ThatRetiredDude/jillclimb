//@ check-pass
use willclimb::{Host, Store, Suspension};
pub async fn answer<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.reply_to(call).unwrap().resume(Ok(&[])).await;
}
