//@ check-pass
use jillclimb_module_state::{ModuleStateHost, Modules, NestedJobs};
pub fn permission<H: ModuleStateHost>(m: &Modules<H>) -> Option<NestedJobs<'_>> {
    m.nested_jobs()
}
