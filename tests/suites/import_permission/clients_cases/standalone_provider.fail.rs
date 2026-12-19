//@ check-fail
//@ diagnostic-span: 5..56
use jillclimb_import_permission::{ImportHost, ImportPermission};
use jillclimb_policy::Host;
pub struct Grant(bool);
impl ImportPermission for Grant {
    fn granted(&self) -> bool { self.0 }
}
pub struct Access(Grant);
impl ImportHost for Access {
    type Imports = Grant;
    fn imports(&self) -> &Grant { &self.0 }
}
pub fn check(host: &Access) -> bool {
    unrelated(host.imports()); host.imports().granted()
    //~^ ERROR E0277
}
pub fn unrelated<T: Host>(_host: &T) {}
