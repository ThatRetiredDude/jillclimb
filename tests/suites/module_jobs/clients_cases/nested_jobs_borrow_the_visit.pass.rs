//@ check-pass
use jillclimb_module_state::{ModuleStateHost, Visit};
pub fn permitted<H: ModuleStateHost>(v: Visit<'_, H>) -> bool {
    let permission = v.nested_jobs();
    let _visit = &v;
    permission.is_some()
}
