//! Segment boundaries and lookbehind belong to one UTF-16 input.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither replacing the input in place nor switching to another slice
/// may carry an ASCII boundary into the middle of a surrogate pair.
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
}
