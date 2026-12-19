//! Rust clients of the suspended frame transfer protocol.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only a full transfer can report successful initialization.
#[test]
fn complete_transfer() {
    check(
        include_str!("clients_cases/complete_transfer.pass.rs"),
        include_str!("clients_cases/complete_transfer.fail.rs"),
    );
    check(
        include_str!("clients_cases/complete_transfer.pass.rs"),
        include_str!("clients_cases/complete_transfer_2.fail.rs"),
    );
}

/// A client cannot retain a destination or begin a second write after copying.
#[test]
fn single_transfer() {
    check(
        include_str!("clients_cases/complete_transfer.pass.rs"),
        include_str!("clients_cases/single_transfer.fail.rs"),
    );
}

/// A receipt from another invocation cannot stand in for this destination.
#[test]
fn destination_lifetime() {
    check(
        include_str!("clients_cases/destination_lifetime.pass.rs"),
        include_str!("clients_cases/destination_lifetime.fail.rs"),
    );
}

/// The active account can only be inspected until its refund is committed.
#[test]
fn original_budget() {
    check(
        include_str!("clients_cases/original_budget.pass.rs"),
        include_str!("clients_cases/original_budget.fail.rs"),
    );
}

/// A zero reservation is not evidence that the account has a parked charge.
#[test]
fn frame_admission() {
    check(
        include_str!("clients_cases/frame_admission.pass.rs"),
        include_str!("clients_cases/frame_admission.fail.rs"),
    );
}

/// A parked image cannot be relaid out or edited through raw host storage.
#[test]
fn admitted_register_image() {
    check(
        include_str!("clients_cases/admitted_register_image.pass.rs"),
        include_str!("clients_cases/admitted_register_image.fail.rs"),
    );
    check(
        include_str!("clients_cases/admitted_register_image.pass.rs"),
        include_str!("clients_cases/admitted_register_image_2.fail.rs"),
    );
}

/// A storage provider cannot copy the call identity onto a different caller.
#[test]
fn opaque_caller() {
    check(
        include_str!("clients_cases/opaque_caller.pass.rs"),
        include_str!("clients_cases/opaque_caller.fail.rs"),
    );
}

/// A collector can reserve scratch from the payer but cannot reopen the stack.
#[test]
fn collecting_frames_borrows_the_stack() {
    check(
        include_str!("clients_cases/collecting_frames_borrows_the_stack.pass.rs"),
        include_str!("clients_cases/collecting_frames_borrows_the_stack.fail.rs"),
    );
}

/// Returning the token to its stack cannot leave a second copy of its key.
#[test]
fn selection_cannot_be_cloned() {
    check(
        include_str!("clients_cases/selection_cannot_be_cloned.pass.rs"),
        include_str!("clients_cases/selection_cannot_be_cloned.fail.rs"),
    );
}
