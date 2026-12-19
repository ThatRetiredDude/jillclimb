//@ check-fail
//@ diagnostic-span: 13..21
use willclimb::{Host, Store, Suspension};
pub async fn answer<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.resume(Ok(&[])).await;
    //~^ ERROR E0599
}
