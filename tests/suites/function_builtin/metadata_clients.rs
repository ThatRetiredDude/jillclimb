//! External callers of function metadata copying.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The target slot cannot issue a continuation independently of its heap.
#[test]
fn issuing_heap() {
    check(
        include_str!("metadata_clients_cases/issuing_heap.pass.rs"),
        include_str!("metadata_clients_cases/issuing_heap.fail.rs"),
    );
}

/// Captured strings remain borrowed until they are installed.
#[test]
fn exclusive_destination() {
    check(
        include_str!("metadata_clients_cases/issuing_heap.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_destination.fail.rs"),
    );
}

/// Publishing metadata cannot replace the budget that paid for the read.
#[test]
fn exclusive_payer() {
    check(
        include_str!("metadata_clients_cases/issuing_heap.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_payer.fail.rs"),
    );
}

/// The destination cannot be another heap's batch.
#[test]
fn fixed_destination() {
    check(
        include_str!("metadata_clients_cases/issuing_heap.pass.rs"),
        include_str!("metadata_clients_cases/fixed_destination.fail.rs"),
    );
}

/// The metadata getter cannot replace the bound receiver.
#[test]
fn original_operands() {
    check(
        include_str!("metadata_clients_cases/original_operands.pass.rs"),
        include_str!("metadata_clients_cases/original_operands.fail.rs"),
    );
}
