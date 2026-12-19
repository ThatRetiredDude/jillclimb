//! WebAssembly memory instructions and aggregate storage.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An instruction handler cannot bypass its destination's write log.
#[test]
fn tracked_write() {
    check(
        include_str!("clients_cases/tracked_write.pass.rs"),
        include_str!("clients_cases/tracked_write.fail.rs"),
    );
}

/// Only a mirror destination can acknowledge pending writes.
#[test]
fn outward_transfer() {
    check(
        include_str!("clients_cases/outward_transfer.pass.rs"),
        include_str!("clients_cases/outward_transfer.fail.rs"),
    );
}

/// A reopened bank cannot consume a store's pending write log.
#[test]
fn independent_mirror() {
    check(
        include_str!("clients_cases/independent_mirror.pass.rs"),
        include_str!("clients_cases/independent_mirror.fail.rs"),
    );
}

/// A reopened byte bank cannot retain an incremental write-log receipt.
#[test]
fn fixed_delta_target() {
    check(
        include_str!("clients_cases/fixed_delta_target.pass.rs"),
        include_str!("clients_cases/fixed_delta_target.fail.rs"),
    );
    check(
        include_str!("clients_cases/fixed_delta_target_2.pass.rs"),
        include_str!("clients_cases/fixed_delta_target_2.fail.rs"),
    );
}

/// The clean bytes and their last pairing cannot be swapped separately.
#[test]
fn mirror_pair() {
    check(
        include_str!("clients_cases/mirror_pair.pass.rs"),
        include_str!("clients_cases/mirror_pair.fail.rs"),
    );
}

/// A general opcode cannot enter the memory dispatch path.
#[test]
fn memory_dispatch() {
    check(
        include_str!("clients_cases/memory_dispatch.pass.rs"),
        include_str!("clients_cases/memory_dispatch.fail.rs"),
    );
}

/// The width cannot be widened after the decoder checks the lane index.
#[test]
fn lane_width() {
    check(
        include_str!("clients_cases/lane_width.pass.rs"),
        include_str!("clients_cases/lane_width.fail.rs"),
    );
}

/// The caller cannot replace a published owner or rebind its field range.
#[test]
fn object_ownership() {
    check(
        include_str!("clients_cases/object_ownership.pass.rs"),
        include_str!("clients_cases/object_ownership.fail.rs"),
    );
}

/// A caller cannot truncate the storage backing live field ranges.
#[test]
fn cell_ownership() {
    check(
        include_str!("clients_cases/cell_ownership.pass.rs"),
        include_str!("clients_cases/cell_ownership.fail.rs"),
    );
}

/// Access through an arbitrary host view cannot move the pairing to
/// another bank or mutate the borrowed bytes outside the write guard.
#[test]
fn fixed_mirror_storage() {
    check(
        include_str!("clients_cases/fixed_mirror_storage.pass.rs"),
        include_str!("clients_cases/fixed_mirror_storage.fail.rs"),
    );
    check(
        include_str!("clients_cases/fixed_mirror_storage.pass.rs"),
        include_str!("clients_cases/fixed_mirror_storage_2.fail.rs"),
    );
}

/// A numeric address from a snapshot or a different store grants no mutable access.
#[test]
fn writes_require_a_memory_entry() {
    check(
        include_str!("clients_cases/writes_require_a_memory_entry.pass.rs"),
        include_str!("clients_cases/writes_require_a_memory_entry.fail.rs"),
    );
}

/// A saved shape cannot be redirected to a sibling type or resized after admission.
#[test]
fn saved_layout() {
    check(
        include_str!("clients_cases/saved_layout.pass.rs"),
        include_str!("clients_cases/saved_layout.fail.rs"),
    );
    check(
        include_str!("clients_cases/saved_layout.pass.rs"),
        include_str!("clients_cases/saved_layout_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/saved_layout.pass.rs"),
        include_str!("clients_cases/saved_layout_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/saved_layout.pass.rs"),
        include_str!("clients_cases/saved_layout_4.fail.rs"),
    );
}

/// An empty record still needs an issued declaration.
#[test]
fn issued_empty_object() {
    check(
        include_str!("clients_cases/issued_empty_object.pass.rs"),
        include_str!("clients_cases/issued_empty_object.fail.rs"),
    );
}

/// A raw immutable marker cannot bypass GC field admission.
#[test]
fn issued_field() {
    check(
        include_str!("clients_cases/issued_field.pass.rs"),
        include_str!("clients_cases/issued_field.fail.rs"),
    );
}

/// Staged locals cannot escape to a second activation or payer.
#[test]
fn exclusive_entry() {
    check(
        include_str!("clients_cases/exclusive_entry.pass.rs"),
        include_str!("clients_cases/exclusive_entry.fail.rs"),
    );
}

/// A prepared move cannot transfer twice, exchange its payer, or erase a stop.
#[test]
fn single_transfer() {
    check(
        include_str!("clients_cases/single_transfer.pass.rs"),
        include_str!("clients_cases/single_transfer.fail.rs"),
    );
    check(
        include_str!("clients_cases/single_transfer.pass.rs"),
        include_str!("clients_cases/single_transfer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/single_transfer.pass.rs"),
        include_str!("clients_cases/single_transfer_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/single_transfer.pass.rs"),
        include_str!("clients_cases/single_transfer_4.fail.rs"),
    );
}

/// A branch cannot consume a previously used selector and argument window.
#[test]
fn single_selection() {
    check(
        include_str!("clients_cases/single_selection.pass.rs"),
        include_str!("clients_cases/single_selection.fail.rs"),
    );
}

/// An unchecked operand cannot enter a field that requires a non-null reference.
#[test]
fn required_reference() {
    check(
        include_str!("clients_cases/required_reference.pass.rs"),
        include_str!("clients_cases/required_reference.fail.rs"),
    );
}

/// Clearing a nullable field requires a hierarchy.
#[test]
fn nullable_reference() {
    check(
        include_str!("clients_cases/nullable_reference.pass.rs"),
        include_str!("clients_cases/nullable_reference.fail.rs"),
    );
}

/// A second log cannot retain the first log's mirror acknowledgment.
#[test]
fn move_pairing() {
    check(
        include_str!("clients_cases/move_pairing.pass.rs"),
        include_str!("clients_cases/move_pairing.fail.rs"),
    );
}

/// A required cell has no null variant, even inside its issuing crate.
#[test]
fn no_null_payload() {
    check(
        include_str!("clients_cases/no_null_payload.pass.rs"),
        include_str!("clients_cases/no_null_payload.fail.rs"),
    );
}

/// A null-only field has no reference payload to replace.
#[test]
fn null_only_cell() {
    check(
        include_str!("clients_cases/null_only_cell.pass.rs"),
        include_str!("clients_cases/null_only_cell.fail.rs"),
    );
}

/// An i31 field cannot contain even another non-null eq reference.
#[test]
fn narrow_cell() {
    check(
        include_str!("clients_cases/narrow_cell.pass.rs"),
        include_str!("clients_cases/narrow_cell.fail.rs"),
    );
}

/// A host callback cannot acknowledge writes on behalf of a bound mirror.
#[test]
fn refresh_requires_the_mirror() {
    check(
        include_str!("clients_cases/refresh_requires_the_mirror.pass.rs"),
        include_str!("clients_cases/refresh_requires_the_mirror.fail.rs"),
    );
}

/// A memory update consumes the selected operation, including its popped operands.
#[test]
fn memory_replay() {
    check(
        include_str!("clients_cases/memory_replay.pass.rs"),
        include_str!("clients_cases/memory_replay.fail.rs"),
    );
}

/// Execution cannot call back into operand storage after admitting a write.
#[test]
fn late_memory_operands() {
    check(
        include_str!("clients_cases/late_memory_operands.pass.rs"),
        include_str!("clients_cases/late_memory_operands.fail.rs"),
    );
}

/// Reference fields must declare their heap and nullability before permitting edits.
#[test]
fn untyped_reference_cell() {
    check(
        include_str!("clients_cases/untyped_reference_cell.pass.rs"),
        include_str!("clients_cases/untyped_reference_cell.fail.rs"),
    );
}

/// A dirty publication cannot acknowledge its peer without a writable target.
#[test]
fn dirty_publication() {
    check(
        include_str!("clients_cases/dirty_publication.pass.rs"),
        include_str!("clients_cases/dirty_publication.fail.rs"),
    );
}

/// Only writes can consume tracked mutable storage.
#[test]
fn read_only_instruction() {
    check(
        include_str!("clients_cases/read_only_instruction.pass.rs"),
        include_str!("clients_cases/read_only_instruction.fail.rs"),
    );
}

/// A disjoint source cannot be promoted to a writable destination.
#[test]
fn disjoint_source() {
    check(
        include_str!("clients_cases/disjoint_source.pass.rs"),
        include_str!("clients_cases/disjoint_source.fail.rs"),
    );
}

/// An admitted field read retains its payer until the value is read.
#[test]
fn record_reader_payer() {
    check(
        include_str!("clients_cases/record_reader_payer.pass.rs"),
        include_str!("clients_cases/record_reader_payer.fail.rs"),
    );
}

/// Captured headers cannot be reassigned while keeping the original payload.
#[test]
fn captured_header() {
    check(
        include_str!("clients_cases/captured_header.pass.rs"),
        include_str!("clients_cases/captured_header.fail.rs"),
    );
}

/// A numeric aggregate slot cannot authorize packed UTF-16 access.
#[test]
fn packed_array_requires_reference() {
    check(
        include_str!("clients_cases/packed_array_requires_reference.pass.rs"),
        include_str!("clients_cases/packed_array_requires_reference.fail.rs"),
    );
    check(
        include_str!("clients_cases/packed_array_requires_reference.pass.rs"),
        include_str!("clients_cases/packed_array_requires_reference_2.fail.rs"),
    );
}

/// A slot alone cannot establish which store issued an exception.
#[test]
fn payload_requires_issuer() {
    check(
        include_str!("clients_cases/payload_requires_issuer.pass.rs"),
        include_str!("clients_cases/payload_requires_issuer.fail.rs"),
    );
}
