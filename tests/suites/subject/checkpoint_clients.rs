//! Constraints on scheduling jobs inside a guest activation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller must ask the module scheduler for permission.
#[test]
fn nested_jobs_require_idle_modules() {
    check(
        "use jillclimb_module_state::{ModuleStateHost, Modules, NestedJobs};
        pub fn permission<H: ModuleStateHost>(m: &Modules<H>) -> Option<NestedJobs<'_>> {
            m.nested_jobs()
        }",
        "m.nested_jobs()",
        "Some(NestedJobs(core::marker::PhantomData))",
        "E0423",
    );
}

/// No module evaluation can start while a nested drain holds permission.
#[test]
fn nested_jobs_borrow_the_scheduler() {
    check(
        "use jillclimb_module_state::{ModuleStateHost, Modules};
        pub fn permitted<H: ModuleStateHost>(m: &mut Modules<H>) -> bool {
            let grant = m.nested_jobs();
            let _shared = &*m;
            grant.is_some()
        }",
        "&*m",
        "&mut *m",
        "E0502",
    );
}
