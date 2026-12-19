//! Compile the caller's view of closure creation and entry.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A function header from another verified program cannot override the
/// callee's strict receiver, register count or entry point.
#[test]
fn entry_resolves_the_callee() {
    check(
        include_str!("clients_cases/entry_resolves_the_callee.pass.rs"),
        include_str!("clients_cases/entry_resolves_the_callee.fail.rs"),
    );
}

/// Publication uses the header of the captured function, and its table
/// cannot be replaced before the closure has been installed.
#[test]
fn capture_borrows_the_header() {
    check(
        include_str!("clients_cases/capture_borrows_the_header.pass.rs"),
        include_str!("clients_cases/capture_borrows_the_header.fail.rs"),
    );
    check(
        include_str!("clients_cases/capture_borrows_the_header.pass.rs"),
        include_str!("clients_cases/capture_borrows_the_header_2.fail.rs"),
    );
}
