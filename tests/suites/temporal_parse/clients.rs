//! Replacing a parsed field must preserve its bounds.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An editable record cannot carry a negative clock displacement.
#[test]
fn replace_time() {
    check(
        include_str!("clients_cases/replace_time.pass.rs"),
        include_str!("clients_cases/replace_time.fail.rs"),
    );
}

/// Choosing minute matching requires a checked whole-minute offset.
#[test]
fn replace_offset() {
    check(
        include_str!("clients_cases/replace_offset.pass.rs"),
        include_str!("clients_cases/replace_offset.fail.rs"),
    );
}
