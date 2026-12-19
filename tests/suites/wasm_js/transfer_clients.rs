//! Synchronization must use the store and memory that paid for the transfer.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A second operation requires a separate charge.
#[test]
fn single_transfer() {
    check(
        include_str!("transfer_clients_cases/single_transfer.pass.rs"),
        include_str!("transfer_clients_cases/single_transfer.fail.rs"),
    );
}

/// A paid transfer cannot target another memory.
#[test]
fn cannot_redirect_transfer() {
    check(
        include_str!("transfer_clients_cases/single_transfer.pass.rs"),
        include_str!("transfer_clients_cases/cannot_redirect_transfer.fail.rs"),
    );
}

/// Growth cannot invalidate the extent that was charged.
#[test]
fn cannot_grow_between_charge_and_transfer() {
    check(
        include_str!("transfer_clients_cases/single_transfer.pass.rs"),
        include_str!("transfer_clients_cases/cannot_grow_between_charge_and_transfer.fail.rs"),
    );
}

/// A validated mirror alone carries no proof of payment.
#[test]
fn cannot_skip_charge() {
    check(
        include_str!("transfer_clients_cases/single_transfer.pass.rs"),
        include_str!("transfer_clients_cases/cannot_skip_charge.fail.rs"),
    );
}
