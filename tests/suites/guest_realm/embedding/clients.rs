//! Paired clients for derived constructor returns.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A derived return rejection cannot be dispatched as a callee error.
#[test]
fn construction_errors_require_caller_restoration() {
    check(
        include_str!("clients_cases/construction_errors_require_caller_restoration.pass.rs"),
        include_str!("clients_cases/construction_errors_require_caller_restoration.fail.rs"),
    );
}

/// A second activation cannot invalidate the selected realm before classification.
#[test]
fn caller_restoration_borrows_the_heap() {
    check(
        include_str!("clients_cases/construction_errors_require_caller_restoration.pass.rs"),
        include_str!("clients_cases/caller_restoration_borrows_the_heap.fail.rs"),
    );
}
