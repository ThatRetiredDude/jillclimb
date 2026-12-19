//! An array edit retains its arguments across guest calls.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_compile_fail::check;

/// Rust rejects replacing the fill value or a bound at any suspension.
#[test]
fn no_replacement_arguments() {
    check(
        include_str!("clients_cases/no_replacement_arguments.pass.rs"),
        include_str!("clients_cases/no_replacement_arguments.fail.rs"),
    );
}
