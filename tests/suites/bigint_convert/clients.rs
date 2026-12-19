//! Admission and writing share a `NumberToBigInt` conversion plan.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The writer cannot substitute a fresh Number after planning.
#[test]
fn writer_requires_the_plan() {
    check(
        include_str!("clients_cases/writer_requires_the_plan.pass.rs"),
        include_str!("clients_cases/writer_requires_the_plan.fail.rs"),
    );
}
