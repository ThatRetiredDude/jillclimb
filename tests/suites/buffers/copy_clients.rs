//! A within-view copy cannot name an unrelated source view.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A transfer between arbitrary spans cannot request copyWithin semantics.
#[test]
fn no_within_mode() {
    check(
        include_str!("copy_clients_cases/no_within_mode.pass.rs"),
        include_str!("copy_clients_cases/no_within_mode.fail.rs"),
    );
}

/// A within-view source is an index in the destination view.
#[test]
fn no_other_source() {
    check(
        include_str!("copy_clients_cases/no_other_source.pass.rs"),
        include_str!("copy_clients_cases/no_other_source.fail.rs"),
    );
}

/// An element conversion cannot swap out the payer of a bulk assignment.
#[test]
fn no_other_payer() {
    check(
        include_str!("copy_clients_cases/no_other_payer.pass.rs"),
        include_str!("copy_clients_cases/no_other_payer.fail.rs"),
    );
}
