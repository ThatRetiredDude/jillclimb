//! Paired clients for the public shared buffer contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An ordinary registry key cannot act as a checked host call request.
#[test]
fn key_does_not_identify_an_argument() {
    check(
        include_str!("clients_cases/key_does_not_identify_an_argument.pass.rs"),
        include_str!("clients_cases/key_does_not_identify_an_argument.fail.rs"),
    );
}

/// The host cannot modify private data while an evaluation is suspended.
#[test]
fn argument_bytes_are_read_only() {
    check(
        include_str!("clients_cases/argument_bytes_are_read_only.pass.rs"),
        include_str!("clients_cases/argument_bytes_are_read_only.fail.rs"),
    );
}

/// Private bytes cannot escape the source view, even if the caller
/// retains the issued binding request.
#[test]
fn private_view_cannot_outlive_the_call() {
    check(
        include_str!("clients_cases/private_view_cannot_outlive_the_call.pass.rs"),
        include_str!("clients_cases/private_view_cannot_outlive_the_call.fail.rs"),
    );
}

/// A grant for one invocation cannot be stored until another service
/// sees the same index, even on another copy of the same snapshot.
#[test]
fn binding_cannot_be_cached() {
    check(
        include_str!("clients_cases/binding_cannot_be_cached.pass.rs"),
        include_str!("clients_cases/binding_cannot_be_cached.fail.rs"),
    );
}
