//@ check-fail
//@ diagnostic-span: 19..26
use jillclimb_module_state::{ModuleStateHost, Modules};
pub fn permitted<H: ModuleStateHost>(m: &mut Modules<H>) -> bool {
    let grant = m.nested_jobs();
    let _shared = &mut *m;
    //~^ ERROR E0502
    grant.is_some()
}
