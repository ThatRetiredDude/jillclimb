//! Bulk buffer operations keep publication under the control of the meter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A view caller cannot supply a synchronous callback to write shared elements.
#[test]
fn cannot_supply_unrestricted_edit() {
    check(
        include_str!("transfer_clients_cases/cannot_supply_unrestricted_edit.pass.rs"),
        include_str!("transfer_clients_cases/cannot_supply_unrestricted_edit.fail.rs"),
    );
}

/// Only the transfer implementation can create or inspect a paid chunk.
#[test]
fn payment_is_private() {
    check(
        include_str!("transfer_clients_cases/payment_is_private.pass.rs"),
        include_str!("transfer_clients_cases/payment_is_private.fail.rs"),
    );
}
