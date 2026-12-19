//! Only rounding selects the pattern associated with a finite amount.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A stale coefficient exponent cannot replace the rounded one.
#[test]
fn rounded_position_is_read_only() {
    check(
        include_str!("clients_cases/rounded_position_is_read_only.pass.rs"),
        include_str!("clients_cases/rounded_position_is_read_only.fail.rs"),
    );
}
