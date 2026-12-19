//! Rounding algorithms require bounded increments and positive steps.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// All updates to a rounding request preserve the unit count bound.
#[test]
fn increment_is_bounded() {
    check(
        include_str!("clients_cases/increment_is_bounded.pass.rs"),
        include_str!("clients_cases/increment_is_bounded.fail.rs"),
    );
}

/// Rounding a signed quantity by an unchecked signed interval is forbidden.
#[test]
fn step_is_positive() {
    check(
        include_str!("clients_cases/step_is_positive.pass.rs"),
        include_str!("clients_cases/step_is_positive.fail.rs"),
    );
}
