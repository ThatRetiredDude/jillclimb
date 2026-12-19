//! Arithmetic dispatch requires converted operands and an arithmetic selector.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Mixed `BigInt` detection cannot skip `ToNumeric` on a metered string.
#[test]
fn classify_after_conversion() {
    check(
        include_str!("arithmetic_cases/classify_after_conversion.pass.rs"),
        include_str!("arithmetic_cases/classify_after_conversion.fail.rs"),
    );
}

/// `BigInt` arithmetic cannot receive a comparison from the bytecode dispatcher.
#[test]
fn arithmetic_excludes_comparisons() {
    check(
        include_str!("arithmetic_cases/arithmetic_excludes_comparisons.pass.rs"),
        include_str!("arithmetic_cases/arithmetic_excludes_comparisons.fail.rs"),
    );
}
