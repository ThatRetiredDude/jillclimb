//! Backing-store identities and transfer authority at the publication boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Aborted allocations can reuse a slot. The old getter leaked that identity.
#[test]
fn no_unpublished_id() {
    check(
        include_str!("clients_cases/no_unpublished_id.pass.rs"),
        include_str!("clients_cases/no_unpublished_id.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_unpublished_id.pass.rs"),
        include_str!("clients_cases/no_unpublished_id_2.fail.rs"),
    );
}

/// Commit cannot pick a different source after allocating the destination.
#[test]
fn no_late_transfer() {
    check(
        include_str!("clients_cases/no_unpublished_id.pass.rs"),
        include_str!("clients_cases/no_late_transfer.fail.rs"),
    );
}

/// Resizing or detaching the source would invalidate the captured shape.
#[test]
fn no_stale_shape() {
    check(
        include_str!("clients_cases/no_stale_shape.pass.rs"),
        include_str!("clients_cases/no_stale_shape.fail.rs"),
    );
}

/// Reporting success without supplying a destination cannot mark a mirror clean.
#[test]
fn mirror_acknowledgement() {
    check(
        include_str!("clients_cases/mirror_acknowledgement.pass.rs"),
        include_str!("clients_cases/mirror_acknowledgement.fail.rs"),
    );
    // A caller cannot replace the staged detach key or commit it without a transfer.
    check(
        include_str!("clients_cases/mirror_acknowledgement.pass.rs"),
        include_str!("clients_cases/mirror_acknowledgement_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/mirror_acknowledgement.pass.rs"),
        include_str!("clients_cases/mirror_acknowledgement_3.fail.rs"),
    );
}

/// Editing a lane consumes its write guard and invalidates the owning mirror.
#[test]
fn local_atomic_write() {
    check(
        include_str!("clients_cases/local_atomic_write.pass.rs"),
        include_str!("clients_cases/local_atomic_write.fail.rs"),
    );
    check(
        include_str!("clients_cases/local_atomic_write.pass.rs"),
        include_str!("clients_cases/local_atomic_write_2.fail.rs"),
    );
}

/// The host may relocate an entire record but cannot rewrite the embedded
/// identity or access the mutable record behind the position check.
#[test]
fn no_relabeling() {
    check(
        include_str!("clients_cases/no_relabeling.pass.rs"),
        include_str!("clients_cases/no_relabeling.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_relabeling.pass.rs"),
        include_str!("clients_cases/no_relabeling_2.fail.rs"),
    );
}

/// A shared prefix charge keeps the buffer store and payer exclusively borrowed.
#[test]
fn prefix_charge_keeps_its_payer() {
    check(
        include_str!("clients_cases/prefix_charge_keeps_its_payer.pass.rs"),
        include_str!("clients_cases/prefix_charge_keeps_its_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/prefix_charge_keeps_its_payer.pass.rs"),
        include_str!("clients_cases/prefix_charge_keeps_its_payer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/prefix_charge_keeps_its_payer.pass.rs"),
        include_str!("clients_cases/prefix_charge_keeps_its_payer_3.fail.rs"),
    );
}

/// A clean destination alone cannot authorize a delta from an unknown peer.
#[test]
fn no_unpaired_delta() {
    check(
        include_str!("clients_cases/no_unpaired_delta.pass.rs"),
        include_str!("clients_cases/no_unpaired_delta.fail.rs"),
    );
}

/// Rust requires a synchronous wrapper installation at the retirement boundary.
#[test]
fn heap_commit_cannot_return_an_uninstalled_id() {
    check(
        include_str!("clients_cases/heap_commit_cannot_return_an_uninstalled_id.pass.rs"),
        include_str!("clients_cases/heap_commit_cannot_return_an_uninstalled_id.fail.rs"),
    );
    check(
        include_str!("clients_cases/heap_commit_cannot_return_an_uninstalled_id.pass.rs"),
        include_str!("clients_cases/heap_commit_cannot_return_an_uninstalled_id_2.fail.rs"),
    );
}

/// A replacement consumes the incoming reservation exactly once.
#[test]
fn no_second_replacement_on_a_kept_charge() {
    check(
        include_str!("clients_cases/no_second_replacement_on_a_kept_charge.pass.rs"),
        include_str!("clients_cases/no_second_replacement_on_a_kept_charge.fail.rs"),
    );
}

/// Deferred retirement can neither redirect the admitted slot nor repeat it.
#[test]
fn retirement_keeps_its_slot() {
    check(
        include_str!("clients_cases/retirement_keeps_its_slot.pass.rs"),
        include_str!("clients_cases/retirement_keeps_its_slot.fail.rs"),
    );
    check(
        include_str!("clients_cases/retirement_keeps_its_slot.pass.rs"),
        include_str!("clients_cases/retirement_keeps_its_slot_2.fail.rs"),
    );
}

/// Direct writes cannot outlive their payer or invalidate it mid-edit.
#[test]
fn slice_borrows_payer() {
    check(
        include_str!("clients_cases/slice_borrows_payer.pass.rs"),
        include_str!("clients_cases/slice_borrows_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/slice_borrows_payer.pass.rs"),
        include_str!("clients_cases/slice_borrows_payer_2.fail.rs"),
    );
}

/// Only a completed stream can authorize escrow on its original payer.
#[test]
fn shared_restore_requires_eof() {
    check(
        include_str!("clients_cases/shared_restore_requires_eof.pass.rs"),
        include_str!("clients_cases/shared_restore_requires_eof.fail.rs"),
    );
    check(
        include_str!("clients_cases/shared_restore_requires_eof.pass.rs"),
        include_str!("clients_cases/shared_restore_requires_eof_2.fail.rs"),
    );
    // A completed stream cannot refund escrow before requesting its grant.
    check(
        include_str!("clients_cases/shared_restore_requires_eof.pass.rs"),
        include_str!("clients_cases/shared_restore_requires_eof_3.fail.rs"),
    );
    // A failed second grant cannot leave the first slot usable.
    check(
        include_str!("clients_cases/shared_restore_requires_eof.pass.rs"),
        include_str!("clients_cases/shared_restore_consumes_table.fail.rs"),
    );
    // The child permission selector cannot capture another host.
    check(
        include_str!("clients_cases/shared_restore_requires_eof.pass.rs"),
        include_str!("clients_cases/shared_restore_selects_receiver.fail.rs"),
    );
}

/// A dense slot number can name a different buffer after collection.
#[test]
fn retirement_requires_mirror_identity() {
    check(
        include_str!("clients_cases/retirement_requires_mirror_identity.pass.rs"),
        include_str!("clients_cases/retirement_requires_mirror_identity.fail.rs"),
    );
}

/// Relocation uses the borrowed table exactly once. Detachment cannot
/// change prefix links between visiting the owners and moving them.
#[test]
fn buffer_collection_borrow() {
    check(
        include_str!("clients_cases/buffer_collection_borrow.pass.rs"),
        include_str!("clients_cases/buffer_collection_borrow.fail.rs"),
    );
    check(
        include_str!("clients_cases/buffer_collection_borrow.pass.rs"),
        include_str!("clients_cases/buffer_collection_borrow_2.fail.rs"),
    );
}

/// A writable local loan cannot survive an independent payer stop.
#[test]
fn extension_loan_holds_its_payer() {
    check(
        include_str!("clients_cases/extension_loan_holds_its_payer.pass.rs"),
        include_str!("clients_cases/extension_loan_holds_its_payer.fail.rs"),
    );
}
