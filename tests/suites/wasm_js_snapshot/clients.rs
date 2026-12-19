//! Reject service authority before binding and after restore.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An uninstalled bridge has no binding to save.
#[test]
fn capture_requires_binding() {
    check(
        include_str!("clients_cases/capture_requires_binding.pass.rs"),
        include_str!("clients_cases/capture_requires_binding.fail.rs"),
    );
    check(
        include_str!("clients_cases/capture_requires_binding.pass.rs"),
        include_str!("clients_cases/capture_requires_binding_2.fail.rs"),
    );
}

/// A restored bridge cannot accept requests until the host regrants it.
#[test]
fn dispatch_requires_grant() {
    check(
        include_str!("clients_cases/dispatch_requires_grant.pass.rs"),
        include_str!("clients_cases/dispatch_requires_grant.fail.rs"),
    );
}

/// A header from another checkpoint cannot reauthorize this bridge.
#[test]
fn rebind_requires_restored_bridge() {
    check(
        include_str!("clients_cases/rebind_requires_restored_bridge.pass.rs"),
        include_str!("clients_cases/rebind_requires_restored_bridge.fail.rs"),
    );
}

/// A standalone store snapshot has no JS identity to regrant.
#[test]
fn rebind_requires_paired_capture() {
    check(
        include_str!("clients_cases/rebind_requires_paired_capture.pass.rs"),
        include_str!("clients_cases/rebind_requires_paired_capture.fail.rs"),
    );
}

/// A parsed Wasm binary alone cannot be retained by the JS module host.
#[test]
fn retention_requires_catalog_admission() {
    check(
        include_str!("clients_cases/retention_requires_catalog_admission.pass.rs"),
        include_str!("clients_cases/retention_requires_catalog_admission.fail.rs"),
    );
}

/// A client cannot mint catalog entries, even from validated modules.
#[test]
fn catalog_entry_is_sealed() {
    check(
        include_str!("clients_cases/retention_requires_catalog_admission.pass.rs"),
        include_str!("clients_cases/catalog_entry_is_sealed.fail.rs"),
    );
}

/// The old eager debit cannot bypass publication, and a pending debit
/// cannot be committed twice or across intervening store mutations.
#[test]
fn retention_is_exclusive_and_single_use() {
    check(
        include_str!("clients_cases/retention_is_exclusive_and_single_use.pass.rs"),
        include_str!("clients_cases/retention_is_exclusive_and_single_use.fail.rs"),
    );
    check(
        include_str!("clients_cases/retention_is_exclusive_and_single_use.pass.rs"),
        include_str!("clients_cases/retention_is_exclusive_and_single_use_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/retention_is_exclusive_and_single_use.pass.rs"),
        include_str!("clients_cases/retention_is_exclusive_and_single_use_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/retention_is_exclusive_and_single_use.pass.rs"),
        include_str!("clients_cases/retention_is_exclusive_and_single_use_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/retention_is_exclusive_and_single_use.pass.rs"),
        include_str!("clients_cases/retention_is_exclusive_and_single_use_5.fail.rs"),
    );
}

/// A capacity-checked append owns its destination and cannot be reused.
#[test]
fn vacant_slot_pins_destination() {
    check(
        include_str!("clients_cases/vacant_slot_pins_destination.pass.rs"),
        include_str!("clients_cases/vacant_slot_pins_destination.fail.rs"),
    );
    check(
        include_str!("clients_cases/vacant_slot_pins_destination.pass.rs"),
        include_str!("clients_cases/vacant_slot_pins_destination_2.fail.rs"),
    );
}

/// A different store cannot replace the one paired with a bridge.
#[test]
fn checkpoint_keeps_its_store() {
    check(
        include_str!("clients_cases/checkpoint_keeps_its_store.pass.rs"),
        include_str!("clients_cases/checkpoint_keeps_its_store.fail.rs"),
    );
}

/// Only the consumed module may receive the issued catalog identity.
#[test]
fn cannot_copy_or_stamp_catalog_index() {
    check(
        include_str!("clients_cases/cannot_copy_or_stamp_catalog_index.pass.rs"),
        include_str!("clients_cases/cannot_copy_or_stamp_catalog_index.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_copy_or_stamp_catalog_index.pass.rs"),
        include_str!("clients_cases/cannot_copy_or_stamp_catalog_index_2.fail.rs"),
    );
}

/// An associated constant cannot mint a different issuer on each use.
#[test]
fn requires_stable_issuer() {
    check(
        include_str!("clients_cases/requires_stable_issuer.pass.rs"),
        include_str!("clients_cases/requires_stable_issuer.fail.rs"),
    );
}

/// A catalog import cannot supply a new policy at store verification
/// or open a second store on the same balance.
#[test]
fn one_import_per_allowance() {
    check(
        include_str!("clients_cases/one_import_per_allowance.pass.rs"),
        include_str!("clients_cases/one_import_per_allowance.fail.rs"),
    );
    check(
        include_str!("clients_cases/one_import_per_allowance.pass.rs"),
        include_str!("clients_cases/one_import_per_allowance_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/one_import_per_allowance.pass.rs"),
        include_str!("clients_cases/one_import_per_allowance_3.fail.rs"),
    );
}

/// Persisted bindings use a trusted decoder, never an in-memory capture.
#[test]
fn persisted_service_needs_stored_header() {
    check(
        include_str!("clients_cases/persisted_service_needs_stored_header.pass.rs"),
        include_str!("clients_cases/persisted_service_needs_stored_header.fail.rs"),
    );
}

/// The JS heap and Wasm store must be captured while borrowing the same bridge.
#[test]
fn pair_requires_live_realm() {
    check(
        include_str!("clients_cases/pair_requires_live_realm.pass.rs"),
        include_str!("clients_cases/pair_requires_live_realm.fail.rs"),
    );
}

/// A stale heap header cannot be written into a live capture pair.
#[test]
fn pair_rejects_replaced_heap() {
    check(
        include_str!("clients_cases/pair_rejects_replaced_heap.pass.rs"),
        include_str!("clients_cases/pair_rejects_replaced_heap.fail.rs"),
    );
}

/// Downloading bytes cannot accidentally change the native memory.
#[test]
fn refresh_is_read_only() {
    check(
        include_str!("clients_cases/refresh_is_read_only.pass.rs"),
        include_str!("clients_cases/refresh_is_read_only.fail.rs"),
    );
}

/// The external backing store identity cannot stand in for a native address.
#[test]
fn identities_are_distinct() {
    check(
        include_str!("clients_cases/identities_are_distinct.pass.rs"),
        include_str!("clients_cases/identities_are_distinct.fail.rs"),
    );
}

/// A caller cannot retarget a checked view to another owner.
#[test]
fn mirror_owner_is_private() {
    check(
        include_str!("clients_cases/mirror_owner_is_private.pass.rs"),
        include_str!("clients_cases/mirror_owner_is_private.fail.rs"),
    );
}

/// Equal peer indices on two heaps cannot authorize a standalone transfer.
#[test]
fn bound_memory_requires_the_bridge() {
    check(
        include_str!("clients_cases/bound_memory_requires_the_bridge.pass.rs"),
        include_str!("clients_cases/bound_memory_requires_the_bridge.fail.rs"),
    );
}

/// An extension cannot retire a bound buffer using a guessed native address.
#[test]
fn bound_retirement_requires_the_native_identity() {
    // A prepared loan must return to its issuing native callback.
    check(
        include_str!("clients_cases/bound_retirement_requires_the_native_identity.pass.rs"),
        include_str!("clients_cases/bound_retirement_requires_the_native_identity.fail.rs"),
    );
    check(
        include_str!("clients_cases/bound_retirement_requires_the_native_identity.pass.rs"),
        include_str!("clients_cases/bound_retirement_requires_the_native_identity_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/bound_retirement_requires_the_native_identity.pass.rs"),
        include_str!("clients_cases/bound_retirement_requires_the_native_identity_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/bound_retirement_requires_the_native_identity_4.pass.rs"),
        include_str!("clients_cases/bound_retirement_requires_the_native_identity_4.fail.rs"),
    );
}

/// A peer writer cannot extract a heap header without a publication check.
#[test]
fn peer_rejects_unchecked_header() {
    check(
        include_str!("clients_cases/peer_rejects_unchecked_header.pass.rs"),
        include_str!("clients_cases/peer_rejects_unchecked_header.fail.rs"),
    );
}

/// Finishing a stale capture again cannot issue a second pair.
#[test]
fn peer_rejects_reused_capture() {
    check(
        include_str!("clients_cases/peer_rejects_unchecked_header.pass.rs"),
        include_str!("clients_cases/peer_rejects_reused_capture.fail.rs"),
    );
}

/// Issuing an alias consumes the call. An adapter cannot drop that request
/// and project the buffer as if core had already bound it.
#[test]
fn alias_consumes_the_buffer_projection() {
    check(
        include_str!("clients_cases/alias_consumes_the_buffer_projection.pass.rs"),
        include_str!("clients_cases/alias_consumes_the_buffer_projection.fail.rs"),
    );
}

/// Host storage cannot copy a pending claim or a Wasm service reservation.
#[test]
fn root_storage_cannot_duplicate_a_transfer() {
    check(
        include_str!("clients_cases/root_storage_cannot_duplicate_a_transfer.pass.rs"),
        include_str!("clients_cases/root_storage_cannot_duplicate_a_transfer.fail.rs"),
    );
}

/// Indexed export lookup requires the instance handle issued by the store.
#[test]
fn export_requires_instance() {
    check(
        include_str!("clients_cases/export_requires_instance.pass.rs"),
        include_str!("clients_cases/export_requires_instance.fail.rs"),
    );
}

/// A saved service alias cannot be supplied as a local transfer key.
#[test]
fn saved_alias_is_not_local() {
    check(
        include_str!("clients_cases/saved_alias_is_not_local.pass.rs"),
        include_str!("clients_cases/saved_alias_is_not_local.fail.rs"),
    );
}
