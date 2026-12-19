//! Paired clients for the guest frame's return state.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A resumed generator must record the realm of the resuming method.
#[test]
fn completion_requires_the_resumer() {
    check(
        include_str!("clients_cases/completion_requires_the_resumer.pass.rs"),
        include_str!("clients_cases/completion_requires_the_resumer.fail.rs"),
    );
}

/// Parking must discard the previous caller's destination and realm.
#[test]
fn suspended_generators_cannot_retain_a_caller() {
    check(
        include_str!("clients_cases/suspended_generators_cannot_retain_a_caller.pass.rs"),
        include_str!("clients_cases/suspended_generators_cannot_retain_a_caller.fail.rs"),
    );
}

/// Returning the initial promise also consumes the caller's destination.
#[test]
fn an_async_destination_requires_the_promise() {
    check(
        include_str!("clients_cases/an_async_destination_requires_the_promise.pass.rs"),
        include_str!("clients_cases/an_async_destination_requires_the_promise.fail.rs"),
    );
}
