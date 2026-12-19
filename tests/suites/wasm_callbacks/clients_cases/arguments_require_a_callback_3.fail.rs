//@ check-fail
//@ diagnostic-span: 13..23
use willclimb::{Callback, Host, Notification, Store};
pub fn input<H: Host>(s: &Store<'_, H>, c: &Callback, _n:&Notification) {
    let _ = s.arguments(c);
    let _ = c.function;
    //~^ ERROR E0616
}
