//@ check-pass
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
    host.imports().granted()
}
pub fn unrelated<T: Host>(_host: &T) {}
