//! Grants for new globals are independent of environment storage.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Lexical work and primary-only restore need no authority over other
/// globals. A storage bound alone cannot select a realm permission.
#[test]
fn storage_has_no_grant() {
    check(
        include_str!("clients_cases/storage_has_no_grant.pass.rs"),
        include_str!("clients_cases/storage_has_no_grant.fail.rs"),
    );
}

/// Cancellation and ordinary Host services cannot stand in for a realm grant.
#[test]
fn requires_explicit_permission() {
    check(
        include_str!("clients_cases/requires_explicit_permission.pass.rs"),
        include_str!("clients_cases/requires_explicit_permission.fail.rs"),
    );
}
