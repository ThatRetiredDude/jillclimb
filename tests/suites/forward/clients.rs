//! Call forwarding accepts only an issued request and its guest result.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only call and apply can enter the forwarding path.
#[test]
fn forwarding_methods() {
    check(
        include_str!("clients_cases/forwarding_methods.pass.rs"),
        include_str!("clients_cases/forwarding_methods.fail.rs"),
    );
}

/// A getter cannot redirect the rest of a pending argument collection.
#[test]
fn original_invocation() {
    check(
        include_str!("clients_cases/original_invocation.pass.rs"),
        include_str!("clients_cases/original_invocation.fail.rs"),
    );
    check(
        include_str!("clients_cases/original_invocation.pass.rs"),
        include_str!("clients_cases/original_invocation_2.fail.rs"),
    );
}
