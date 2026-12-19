//@ check-fail
//@ diagnostic-span: 12..41
use willclimb::{EqRef, Host, HostRef, Store};
pub fn wrap<H: Host>(s: &mut Store<'_, H>, r: HostRef<EqRef>) {
    drop(s.wrap_extern(EqRef::Struct(0)));
    //~^ ERROR E0308
}
