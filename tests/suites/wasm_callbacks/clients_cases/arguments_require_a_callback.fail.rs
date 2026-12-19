//@ check-fail
//@ diagnostic-span: 15..28
use willclimb::{Callback, Host, Notification, Store};
pub fn input<H: Host>(s: &Store<'_, H>, c: &Callback, _n:&Notification) {
    let _ = s.arguments(_n);
    //~^ ERROR E0308
    let _ = c.function();
}
