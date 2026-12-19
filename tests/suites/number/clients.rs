//! Admission requirements for Number text conversion.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Raw bytes cannot reach digit generation.
#[test]
fn formatter_requires_radix() {
    check(
        include_str!("clients_cases/formatter_requires_radix.pass.rs"),
        include_str!("clients_cases/formatter_requires_radix.fail.rs"),
    );
}

/// A nonzero value alone does not prove membership in the range 2 through 36.
#[test]
fn radix_constructor_is_private() {
    check(
        include_str!("clients_cases/radix_constructor_is_private.pass.rs"),
        include_str!("clients_cases/radix_constructor_is_private.fail.rs"),
    );
}

/// Raw nonfinite values cannot reach exact decimal digit extraction.
#[test]
fn digit_extraction_requires_a_finite_number() {
    check(
        include_str!("clients_cases/digit_extraction_requires_a_finite_number.pass.rs"),
        include_str!("clients_cases/digit_extraction_requires_a_finite_number.fail.rs"),
    );
}
