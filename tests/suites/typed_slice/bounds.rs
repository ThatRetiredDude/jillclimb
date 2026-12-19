//! A suspended start conversion keeps the original end operand.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither slice nor subarray can substitute another call's end coercion.
#[test]
fn resume_without_arguments() {
    check(
        include_str!("bounds_cases/resume_without_arguments.pass.rs"),
        include_str!("bounds_cases/resume_without_arguments.fail.rs"),
    );
}
