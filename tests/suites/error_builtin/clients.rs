//! Aggregate option reads must return to a frame that can collect errors.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The ordinary error handler cannot resume an aggregate option read.
#[test]
fn aggregate_requires_a_collection_frame() {
    check(
        include_str!("clients_cases/aggregate_requires_a_collection_frame.pass.rs"),
        include_str!("clients_cases/aggregate_requires_a_collection_frame.fail.rs"),
    );
}

/// An Error reply cannot substitute new constructor arguments.
#[test]
fn no_replacement_call() {
    check(
        include_str!("clients_cases/no_replacement_call.pass.rs"),
        include_str!("clients_cases/no_replacement_call.fail.rs"),
    );
}
