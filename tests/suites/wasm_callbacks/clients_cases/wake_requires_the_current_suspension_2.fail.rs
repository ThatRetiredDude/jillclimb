//@ check-fail
//@ diagnostic-span: 13..42
use willclimb::{Host, Notification, Store};
pub fn wake<H: Host>(store: &mut Store<'_, H>, n: &Notification) -> usize {
    let wake = store.notification(n).unwrap();
    let _ = store.abandon(n.suspension());
    //~^ ERROR E0502
    wake.address
}
