//! UTC offsets carry range and matching precision across crate boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller must admit a nanosecond offset before zone resolution.
#[test]
fn unchecked_offset() {
    check(
        include_str!("clients_cases/unchecked_offset.pass.rs"),
        include_str!("clients_cases/unchecked_offset.fail.rs"),
    );
}

/// An exact offset cannot request minute matching without a whole-minute value.
#[test]
fn rounded_match_requires_minutes() {
    check(
        include_str!("clients_cases/rounded_match_requires_minutes.pass.rs"),
        include_str!("clients_cases/rounded_match_requires_minutes.fail.rs"),
    );
}
