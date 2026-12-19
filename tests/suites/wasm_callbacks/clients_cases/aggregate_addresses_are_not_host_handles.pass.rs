//@ check-pass
use willclimb::{EqRef, Host, HostRef, Store};
pub fn wrap<H: Host>(s: &mut Store<'_, H>, r: HostRef<EqRef>) {
    drop(s.wrap_extern(r));
}
