//@ check-pass
use willclimb::{Host, Notification, Store};
pub fn wake<H: Host>(store: &mut Store<'_, H>, n: &Notification) -> usize {
    let wake = store.notification(n).unwrap();
    let _ = n.suspension();
    wake.address
}
