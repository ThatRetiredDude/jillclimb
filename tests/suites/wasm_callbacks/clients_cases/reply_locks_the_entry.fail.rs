//@ check-fail
//@ diagnostic-span: 5..50
use willclimb::{Host, Store, Suspension};
pub async fn answer<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let reply = s.reply_to(call).unwrap();
    let _ = s.abandon(call); let _ = reply.resume(Ok(&[])).await;
    //~^ ERROR E0499
}
