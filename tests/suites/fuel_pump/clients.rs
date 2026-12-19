//! Scheduling guarantees shared by the two embedding APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither engine may ask the pump to replenish a hard quota. The
/// resulting request cannot be edited into an impossible range.
#[test]
fn requests_have_ordered_bounds_for_refillable_resources() {
    check(
        include_str!("clients_cases/requests_have_ordered_bounds_for_refillable_resources.pass.rs"),
        include_str!("clients_cases/requests_have_ordered_bounds_for_refillable_resources.fail.rs"),
    );
    check(
        include_str!("clients_cases/requests_have_ordered_bounds_for_refillable_resources.pass.rs"),
        include_str!(
            "clients_cases/requests_have_ordered_bounds_for_refillable_resources_2.fail.rs"
        ),
    );
}

/// A second grant requires a fresh observation even after a partial grant.
#[test]
fn grant_consumes_ticket() {
    check(
        include_str!("clients_cases/grant_consumes_ticket.pass.rs"),
        include_str!("clients_cases/grant_consumes_ticket.fail.rs"),
    );
}

/// A lock cannot erase scheduler state into a shared static slot, even
/// when it attempts to restrict the lifetime of the state it accepts.
#[test]
fn locks_accept_short_borrows() {
    check(
        include_str!("clients_cases/locks_accept_short_borrows.pass.rs"),
        include_str!("clients_cases/locks_accept_short_borrows.fail.rs"),
    );
    check(
        include_str!("clients_cases/locks_accept_short_borrows.pass.rs"),
        include_str!("clients_cases/locks_accept_short_borrows_2.fail.rs"),
    );
}
