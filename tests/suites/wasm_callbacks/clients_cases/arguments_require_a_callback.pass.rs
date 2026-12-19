//@ check-pass
use willclimb::{Callback, Host, Notification, Store};
pub fn input<H: Host>(s: &Store<'_, H>, c: &Callback, _n:&Notification) {
    let _ = s.arguments(c);
    let _ = c.function();
}
