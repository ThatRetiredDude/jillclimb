//! Wasm numeric kernels accept only typed operations and exact operands.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An already rounded binary64 intermediate cannot enter integer conversion.
#[test]
fn single_rounding() {
    check(
        include_str!("real_clients_cases/single_rounding.pass.rs"),
        include_str!("real_clients_cases/single_rounding.fail.rs"),
    );
}

/// A sign-extended word cannot be passed as an unsigned integer.
#[test]
fn unsigned_word() {
    check(
        include_str!("real_clients_cases/unsigned_word.pass.rs"),
        include_str!("real_clients_cases/unsigned_word.fail.rs"),
    );
}

/// The comparison kernel rejects unrelated instructions and mixed operand types.
#[test]
fn comparison() {
    check(
        include_str!("real_clients_cases/comparison.pass.rs"),
        include_str!("real_clients_cases/comparison.fail.rs"),
    );
    check(
        include_str!("real_clients_cases/comparison.pass.rs"),
        include_str!("real_clients_cases/comparison_2.fail.rs"),
    );
}

/// Shuffle and extract take different immediates. A generic opcode cannot
/// reach lane execution, and a shuffle mask cannot stand in for a lane.
#[test]
fn lane_dispatch() {
    check(
        include_str!("real_clients_cases/lane_dispatch.pass.rs"),
        include_str!("real_clients_cases/lane_dispatch.fail.rs"),
    );
    check(
        include_str!("real_clients_cases/lane_dispatch.pass.rs"),
        include_str!("real_clients_cases/lane_dispatch_2.fail.rs"),
    );
}

/// A saturating conversion produces the requested integer without a trap.
#[test]
fn saturated_result() {
    check(
        include_str!("real_clients_cases/saturated_result.pass.rs"),
        include_str!("real_clients_cases/saturated_result.fail.rs"),
    );
    check(
        include_str!("real_clients_cases/saturated_result.pass.rs"),
        include_str!("real_clients_cases/saturated_result_2.fail.rs"),
    );
    check(
        include_str!("real_clients_cases/saturated_result.pass.rs"),
        include_str!("real_clients_cases/saturated_result_3.fail.rs"),
    );
}

/// Trapping conversions retain the width and signedness of their payload.
#[test]
fn wide_result() {
    check(
        include_str!("real_clients_cases/wide_result.pass.rs"),
        include_str!("real_clients_cases/wide_result.fail.rs"),
    );
    check(
        include_str!("real_clients_cases/wide_result.pass.rs"),
        include_str!("real_clients_cases/wide_result_2.fail.rs"),
    );
}
