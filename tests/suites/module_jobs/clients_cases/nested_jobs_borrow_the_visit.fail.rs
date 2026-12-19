//@ check-fail
//@ diagnostic-span: 5..20
use jillclimb_module_state::{ModuleStateHost, Visit};
pub fn permitted<H: ModuleStateHost>(v: Visit<'_, H>) -> bool {
    let permission = v.nested_jobs();
    let _visit = v;
    //~^ ERROR E0505
    permission.is_some()
}
