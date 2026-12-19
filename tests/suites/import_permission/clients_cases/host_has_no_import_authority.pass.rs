//@ check-pass
use jillclimb_import_permission::{ImportHost, ImportPermission};
use jillclimb_policy::Host;
pub fn check<T: Host, P: ImportHost>(_host: &T, provider: &P) -> bool {
    provider.imports().granted()
}
