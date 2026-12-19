//! Constraints on scheduling jobs inside a guest activation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller must ask the module scheduler for permission.
#[test]
fn nested_jobs_require_idle_modules() {
    check(
        include_str!("checkpoint_clients_cases/nested_jobs_require_idle_modules.pass.rs"),
        include_str!("checkpoint_clients_cases/nested_jobs_require_idle_modules.fail.rs"),
    );
}

/// No module evaluation can start while a nested drain holds permission.
#[test]
fn nested_jobs_borrow_the_scheduler() {
    check(
        include_str!("checkpoint_clients_cases/nested_jobs_borrow_the_scheduler.pass.rs"),
        include_str!("checkpoint_clients_cases/nested_jobs_borrow_the_scheduler.fail.rs"),
    );
}
