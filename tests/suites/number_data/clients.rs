//! Only rounding selects the pattern associated with a finite amount.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The initial scale cannot supply a label until it receives the final exponent.
#[test]
fn initial_scale_has_no_label() {
    check(
        include_str!("clients_cases/initial_scale_has_no_label.pass.rs"),
        include_str!("clients_cases/initial_scale_has_no_label.fail.rs"),
    );
}
