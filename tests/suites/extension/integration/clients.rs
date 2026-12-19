//! An embedder may observe slot numbers but cannot pass them back to the VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Every realm-local input to guest execution must carry its issuer.
#[test]
fn calls_require_issued_handles() {
    check(
        include_str!("clients_cases/calls_require_issued_handles.pass.rs"),
        include_str!("clients_cases/calls_require_issued_handles.fail.rs"),
    );
    check(
        include_str!("clients_cases/calls_require_issued_handles.pass.rs"),
        include_str!("clients_cases/calls_require_issued_handles_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/calls_require_issued_handles.pass.rs"),
        include_str!("clients_cases/calls_require_issued_handles_3.fail.rs"),
    );
}

/// Stripping the owner for inspection does not allow minting a new handle.
#[test]
fn raw_slots_have_no_authority() {
    check(
        include_str!("clients_cases/raw_slots_have_no_authority.pass.rs"),
        include_str!("clients_cases/raw_slots_have_no_authority.fail.rs"),
    );
}

/// None of the inspection APIs accept bare serialized positions.
#[test]
fn inspection_requires_issued_handles() {
    check(
        include_str!("clients_cases/inspection_requires_issued_handles.pass.rs"),
        include_str!("clients_cases/inspection_requires_issued_handles.fail.rs"),
    );
    check(
        include_str!("clients_cases/inspection_requires_issued_handles.pass.rs"),
        include_str!("clients_cases/inspection_requires_issued_handles_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/inspection_requires_issued_handles.pass.rs"),
        include_str!("clients_cases/inspection_requires_issued_handles_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/inspection_requires_issued_handles.pass.rs"),
        include_str!("clients_cases/inspection_requires_issued_handles_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/inspection_requires_issued_handles.pass.rs"),
        include_str!("clients_cases/inspection_requires_issued_handles_5.fail.rs"),
    );
}

/// Restoring needs an object selected by the checkpoint, not a raw
/// slot, an arbitrary live handle, or a fabricated receipt.
#[test]
fn object_restore_needs_the_checkpoint() {
    check(
        include_str!("clients_cases/object_restore_needs_the_checkpoint.pass.rs"),
        include_str!("clients_cases/object_restore_needs_the_checkpoint.fail.rs"),
    );
    check(
        include_str!("clients_cases/object_restore_needs_the_checkpoint.pass.rs"),
        include_str!("clients_cases/object_restore_needs_the_checkpoint_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/object_restore_needs_the_checkpoint.pass.rs"),
        include_str!("clients_cases/object_restore_needs_the_checkpoint_3.fail.rs"),
    );
}

/// Slot numbers are data, not authority to pick objects in a live capture.
#[test]
fn only_stored_metadata_can_decode_slots() {
    check(
        include_str!("clients_cases/only_stored_metadata_can_decode_slots.pass.rs"),
        include_str!("clients_cases/only_stored_metadata_can_decode_slots.fail.rs"),
    );
    check(
        include_str!("clients_cases/only_stored_metadata_can_decode_slots.pass.rs"),
        include_str!("clients_cases/only_stored_metadata_can_decode_slots_2.fail.rs"),
    );
}

/// Only a checkpoint-selected object can claim a restored private function.
#[test]
fn private_claim_requires_saved_object() {
    check(
        include_str!("clients_cases/private_claim_requires_saved_object.pass.rs"),
        include_str!("clients_cases/private_claim_requires_saved_object.fail.rs"),
    );
}

/// Paired capture requires the function reservation even when a live
/// alias addresses the same root.
#[test]
fn service_capture_requires_a_reservation() {
    check(
        include_str!("clients_cases/service_capture_requires_a_reservation.pass.rs"),
        include_str!("clients_cases/service_capture_requires_a_reservation.fail.rs"),
    );
}

/// Ordinary callbacks cannot manufacture a native reply. Even trusted
/// services consume their invocation when they commit an action.
#[test]
fn native_delivery_consumes_the_authorized_call() {
    check(
        include_str!("clients_cases/native_delivery_consumes_the_authorized_call.pass.rs"),
        include_str!("clients_cases/native_delivery_consumes_the_authorized_call.fail.rs"),
    );
    check(
        include_str!("clients_cases/native_delivery_consumes_the_authorized_call.pass.rs"),
        include_str!("clients_cases/native_delivery_consumes_the_authorized_call_2.fail.rs"),
    );
}

/// A native regrant requires the saved authority and an explicit peer check.
#[test]
fn native_regrant_checks_both_peers() {
    check(
        include_str!("clients_cases/native_regrant.pass.rs"),
        include_str!("clients_cases/native_regrant_handle.fail.rs"),
    );
    check(
        include_str!("clients_cases/native_regrant.pass.rs"),
        include_str!("clients_cases/native_regrant_peer.fail.rs"),
    );
}
