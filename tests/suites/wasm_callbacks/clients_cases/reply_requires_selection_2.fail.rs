//@ check-fail
//@ diagnostic-span: 15..31
use willclimb::{Host, Store, Suspension};
pub async fn answer<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.reply_to(0usize).unwrap().resume(Ok(&[])).await;
    //~^ ERROR E0308
}
