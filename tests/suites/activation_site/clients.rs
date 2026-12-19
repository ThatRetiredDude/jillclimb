//! Suspension sites accepted by the frame reader and interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Async generators yield a value instead of forwarding a delegate's result.
#[test]
fn async_yield_cannot_forward_iterator_result() {
    check(
        include_str!("clients_cases/async_yield_cannot_forward_iterator_result.pass.rs"),
        include_str!("clients_cases/async_yield_cannot_forward_iterator_result.fail.rs"),
    );
}

/// The continuation checker requires a suspended receiver.
#[test]
fn executing_generator_has_no_continuation() {
    check(
        include_str!("clients_cases/executing_generator_has_no_continuation.pass.rs"),
        include_str!("clients_cases/executing_generator_has_no_continuation.fail.rs"),
    );
}
