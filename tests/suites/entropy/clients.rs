//! Verify the capability surface of external generic clients.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The compiler cannot request entropy through its storage bounds.
#[test]
fn compiler_has_no_entropy() {
    check(
        include_str!("clients_cases/compiler_has_no_entropy.pass.rs"),
        include_str!("clients_cases/compiler_has_no_entropy.fail.rs"),
    );
}

/// A provider cannot reach clock services through the entropy trait.
#[test]
fn entropy_has_no_clock() {
    check(
        include_str!("clients_cases/entropy_has_no_clock.pass.rs"),
        include_str!("clients_cases/entropy_has_no_clock.fail.rs"),
    );
}
