//! External clients of the Wasm GC reference interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A host cannot pass a raw word as an i31 or bypass its constructors.
#[test]
fn canonical_payload() {
    check(
        include_str!("clients_cases/canonical_payload.pass.rs"),
        include_str!("clients_cases/canonical_payload.fail.rs"),
    );
    check(
        include_str!("clients_cases/canonical_payload.pass.rs"),
        include_str!("clients_cases/canonical_payload_2.fail.rs"),
    );
}

/// The store wraps only non-null eq references.
#[test]
fn wrap_eq_only() {
    check(
        include_str!("clients_cases/wrap_eq_only.pass.rs"),
        include_str!("clients_cases/wrap_eq_only.fail.rs"),
    );
}

/// A wrapper index cannot be used as an aggregate index.
#[test]
fn distinct_index() {
    check(
        include_str!("clients_cases/distinct_index.pass.rs"),
        include_str!("clients_cases/distinct_index.fail.rs"),
    );
}

/// An indirect call target carries the same address kind as a direct call.
#[test]
fn function_reference() {
    check(
        include_str!("clients_cases/function_reference.pass.rs"),
        include_str!("clients_cases/function_reference.fail.rs"),
    );
    check(
        include_str!("clients_cases/function_reference.pass.rs"),
        include_str!("clients_cases/function_reference_2.fail.rs"),
    );
}
