//@ check-fail
//@ diagnostic-span: 15..40
use willclimb::{Callback, Host, Notification, Store};
pub fn input<H: Host>(s: &Store<'_, H>, c: &Callback, _n:&Notification) {
    let _ = s.arguments(c.suspension());
    //~^ ERROR E0308
    let _ = c.function();
}
