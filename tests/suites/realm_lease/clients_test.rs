//! A borrowed slot grants only the operations of the lease that holds it.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Holding the read lease prevents upgrading or mutating a borrowed
/// value. The value cannot survive release of the slot.
#[test]
fn read_permissions() {
    check(
        include_str!("clients_test_cases/read_permissions.pass.rs"),
        include_str!("clients_test_cases/read_permissions.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/read_permissions.pass.rs"),
        include_str!("clients_test_cases/read_permissions_2.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/read_permissions.pass.rs"),
        include_str!("clients_test_cases/read_permissions_3.fail.rs"),
    );
}

/// Clearing the pending flag directly would bypass the publication check.
#[test]
fn pending_flag_is_private() {
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/pending_flag_is_private.fail.rs"),
    );
}

/// Both lease kinds can move even if the state is only Send.
/// An unsynchronized Cell cannot supply a realm lock.
#[test]
fn synchronized_slot() {
    check(
        include_str!("clients_test_cases/synchronized_slot.pass.rs"),
        include_str!("clients_test_cases/synchronized_slot.fail.rs"),
    );
}

/// Every mutable transfer needs a cleanup hook for the exact state type.
#[test]
fn retirement_is_required_and_typed() {
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/retirement_is_required_and_typed.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/retirement_is_required_and_typed_2.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/retirement_is_required_and_typed_3.fail.rs"),
    );
}

/// A snapshot lease suppresses notification on drop. A second poll cannot
/// register a waker waiting for that lease to release the slot.
#[test]
fn cannot_rearm_while_holding_snapshot_lease() {
    check(
        include_str!("clients_test_cases/cannot_rearm_while_holding_snapshot_lease.pass.rs"),
        include_str!("clients_test_cases/cannot_rearm_while_holding_snapshot_lease.fail.rs"),
    );
}

/// A marker cannot clear itself, move to another lease or override
/// the host and budget selected at acquisition.
#[test]
fn publication_requires_the_original_lease() {
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/publication_requires_the_original_lease.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/publication_requires_the_original_lease_2.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/pending_flag_is_private.pass.rs"),
        include_str!("clients_test_cases/publication_requires_the_original_lease_3.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/publication_requires_the_original_lease_4.pass.rs"),
        include_str!("clients_test_cases/publication_requires_the_original_lease_4.fail.rs"),
    );
}

/// Polling the budget during observation grants no guest write access.
#[test]
fn inspection_cannot_edit() {
    check(
        include_str!("clients_test_cases/inspection_cannot_edit.pass.rs"),
        include_str!("clients_test_cases/inspection_cannot_edit.fail.rs"),
    );
}

/// The host never receives ownership as the result of a slot edit.
#[test]
fn lock_cannot_carry_transferred_ownership() {
    check(
        include_str!("clients_test_cases/lock_cannot_carry_transferred_ownership.pass.rs"),
        include_str!("clients_test_cases/lock_cannot_carry_transferred_ownership.fail.rs"),
    );
}

/// Export must keep the original slot's hooks and its waiter until the
/// accepted edit ends.
#[test]
fn snapshot_cannot_replace_owner() {
    check(
        include_str!("clients_test_cases/snapshot_cannot_replace_owner.pass.rs"),
        include_str!("clients_test_cases/snapshot_cannot_replace_owner.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/snapshot_cannot_replace_owner.pass.rs"),
        include_str!("clients_test_cases/snapshot_cannot_replace_owner_2.fail.rs"),
    );
}
