//@ check-fail
//@ diagnostic-span: 5..48
use jillclimb_module_state::{ModuleStateHost, Modules, NestedJobs};
pub fn permission<H: ModuleStateHost>(m: &Modules<H>) -> Option<NestedJobs<'_>> {
    Some(NestedJobs(core::marker::PhantomData))
    //~^ ERROR E0423
}
