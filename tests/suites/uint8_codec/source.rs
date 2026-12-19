//! The second pass is bound to the measured source.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A same-length spelling can change every output byte without changing
/// the read or written counts. It must be impossible to substitute one.
#[test]
fn borrowed_input() {
    check(
        include_str!("source_cases/borrowed_input.pass.rs"),
        include_str!("source_cases/borrowed_input.fail.rs"),
    );
    check(
        include_str!("source_cases/borrowed_input.pass.rs"),
        include_str!("source_cases/borrowed_input_2.fail.rs"),
    );
    check(
        include_str!("source_cases/borrowed_input.pass.rs"),
        include_str!("source_cases/borrowed_input_3.fail.rs"),
    );
}
