//@ check-fail
//@ diagnostic-span: 16..23
use willclimb::{Host, Notification, Store};
pub fn wake<H: Host>(store: &mut Store<'_, H>, n: &Notification) -> usize {
    let wake = &n.wake;
    //~^ ERROR E0616
    let _ = n.suspension();
    wake.address
}
