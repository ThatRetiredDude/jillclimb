//! Locale scans must make their suspension policy explicit.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The asynchronous parser does not implicitly adapt a synchronous fuel debit.
#[test]
fn tick_closures_do_not_implement_work() {
    check(
        include_str!("clients_cases/tick_closures_do_not_implement_work.pass.rs"),
        include_str!("clients_cases/tick_closures_do_not_implement_work.fail.rs"),
    );
}

/// A new implementation must define the asynchronous step even if it has a tick.
#[test]
fn step_has_no_synchronous_default() {
    check(
        include_str!("clients_cases/step_has_no_synchronous_default.pass.rs"),
        include_str!("clients_cases/step_has_no_synchronous_default.fail.rs"),
    );
}
