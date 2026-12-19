//@ check-pass
use willclimb::{EqRef, Host, HostRef, Store};
pub fn wrap<H: Host>(s: &mut Store<'_, H>, r: HostRef<EqRef>) {
    let _ = s.wrap_extern(r);
}
