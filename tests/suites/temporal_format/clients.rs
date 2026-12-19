//! Formatting accepts only checked class bounds and precision.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Precision above nanoseconds cannot be supplied through raw options.
#[test]
fn unchecked_precision() {
    check(
        include_str!("clients_cases/unchecked_precision.pass.rs"),
        include_str!("clients_cases/unchecked_precision.fail.rs"),
    );
}

/// Intermediate ISO values may exceed individual Temporal class limits.
#[test]
fn unchecked_slots() {
    check(
        include_str!("clients_cases/unchecked_slots.pass.rs"),
        include_str!("clients_cases/unchecked_slots.fail.rs"),
    );
}

/// Narrowed integers have already lost the sign, magnitude or nonfinite input.
#[test]
fn original_number() {
    check(
        include_str!("clients_cases/original_number.pass.rs"),
        include_str!("clients_cases/original_number.fail.rs"),
    );
}
