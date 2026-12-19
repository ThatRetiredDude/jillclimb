//! External clients of `BigInt` operation plans.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A division cannot replace its admitted divisor during execution.
#[test]
fn division_requires_plan() {
    check(
        include_str!("clients_cases/division_requires_plan.pass.rs"),
        include_str!("clients_cases/division_requires_plan.fail.rs"),
    );
}

/// Changing an operand after computing the storage bound is a borrow error.
#[test]
fn width_keeps_original_input() {
    check(
        include_str!("clients_cases/width_keeps_original_input.pass.rs"),
        include_str!("clients_cases/width_keeps_original_input.fail.rs"),
    );
}

/// The scratch buffer exposes only a checked borrow of the admitted extent.
#[test]
fn scratch_hides_raw_host_view() {
    check(
        include_str!("clients_cases/scratch_hides_raw_host_view.pass.rs"),
        include_str!("clients_cases/scratch_hides_raw_host_view.fail.rs"),
    );
}
