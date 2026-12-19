//! External clients of the Wasm SIMD lane API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An instruction immediate must be checked against a width before vector access.
#[test]
fn raw_immediate() {
    check(
        include_str!("lane_cases/raw_immediate.pass.rs"),
        include_str!("lane_cases/raw_immediate.fail.rs"),
    );
}

/// A byte lane may be out of range as a double lane.
#[test]
fn changing_width() {
    check(
        include_str!("lane_cases/changing_width.pass.rs"),
        include_str!("lane_cases/changing_width.fail.rs"),
    );
}
