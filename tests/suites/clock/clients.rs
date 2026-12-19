//! Compile valid external clients and reject unwanted clock authority.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The compiler's storage interface cannot read a clock.
#[test]
fn compiler_has_no_clock() {
    check(
        include_str!("clients_cases/compiler_has_no_clock.pass.rs"),
        include_str!("clients_cases/compiler_has_no_clock.fail.rs"),
    );
}

/// A time source need not implement any random number generator.
#[test]
fn clock_has_no_entropy() {
    check(
        include_str!("clients_cases/clock_has_no_entropy.pass.rs"),
        include_str!("clients_cases/clock_has_no_entropy.fail.rs"),
    );
}
