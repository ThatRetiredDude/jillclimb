//@ check-pass
use jillclimb_module_state::{ModuleStateHost, Modules};
pub fn permitted<H: ModuleStateHost>(m: &mut Modules<H>) -> bool {
    let grant = m.nested_jobs();
    let _shared = &*m;
    grant.is_some()
}
