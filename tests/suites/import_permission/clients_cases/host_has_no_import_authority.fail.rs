//@ check-fail
//@ diagnostic-span: 5..20
use jillclimb_import_permission::{ImportHost, ImportPermission};
use jillclimb_policy::Host;
pub fn check<T: Host, P: ImportHost>(_host: &T, provider: &P) -> bool {
    _host.imports().granted()
    //~^ ERROR E0599
}
