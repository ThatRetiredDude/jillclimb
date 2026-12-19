//! Class declarations and retained private definitions have distinct roles.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The heap publishes a single new function per class declaration.
#[test]
fn field_is_not_a_declaration() {
    check(
        include_str!("clients_cases/field_is_not_a_declaration.pass.rs"),
        include_str!("clients_cases/field_is_not_a_declaration.fail.rs"),
    );
}

/// An instance brand cannot capture a mutable field as a shared method.
#[test]
fn field_is_not_a_definition() {
    check(
        include_str!("clients_cases/field_is_not_a_definition.pass.rs"),
        include_str!("clients_cases/field_is_not_a_definition.fail.rs"),
    );
}

/// Once parsed, a pair cannot be changed to use the same function twice.
#[test]
fn accessor_references_are_sealed() {
    check(
        include_str!("clients_cases/accessor_references_are_sealed.pass.rs"),
        include_str!("clients_cases/accessor_references_are_sealed.fail.rs"),
    );
}

/// Arbitrary private insertion would bypass class, home, and batch ownership checks.
#[test]
fn method_requires_a_batch() {
    check(
        include_str!("clients_cases/method_requires_a_batch.pass.rs"),
        include_str!("clients_cases/method_requires_a_batch.fail.rs"),
    );
}

/// A suspended stamp keeps the payer it matched before the first fuel wait.
#[test]
fn stamp_borrows_payer_until_completion() {
    check(
        include_str!("clients_cases/stamp_borrows_payer_until_completion.pass.rs"),
        include_str!("clients_cases/stamp_borrows_payer_until_completion.fail.rs"),
    );
}
