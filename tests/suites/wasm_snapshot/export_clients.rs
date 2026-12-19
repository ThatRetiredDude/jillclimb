//! Store export holds the original task until the checkpoint commits.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A task cannot be exchanged between the header and final accounting.
#[test]
fn checkpoint_borrows_the_original_task() {
    check(
        include_str!("export_clients_cases/checkpoint_borrows_the_original_task.pass.rs"),
        include_str!("export_clients_cases/checkpoint_borrows_the_original_task.fail.rs"),
    );
}

/// A writer no longer exposes an unfinished checkpoint.
#[test]
fn checkpoint_requires_commit() {
    check(
        include_str!("export_clients_cases/checkpoint_requires_commit.pass.rs"),
        include_str!("export_clients_cases/checkpoint_requires_commit.fail.rs"),
    );
}

/// Spent counters on an admitted checkpoint are read-only.
#[test]
fn checkpoint_cannot_refund_fuel() {
    check(
        include_str!("export_clients_cases/checkpoint_cannot_refund_fuel.pass.rs"),
        include_str!("export_clients_cases/checkpoint_cannot_refund_fuel.fail.rs"),
    );
}

/// A captured checkpoint cannot authorize more live active segments.
#[test]
fn checkpoint_cannot_revive_a_segment() {
    check(
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment.pass.rs"),
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment.fail.rs"),
    );
    check(
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment_2.pass.rs"),
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment_2.fail.rs"),
    );
    check(
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment_3.pass.rs"),
        include_str!("export_clients_cases/checkpoint_cannot_revive_a_segment_3.fail.rs"),
    );
}

/// Decoded fields require explicit authorization and version admission.
#[test]
fn unchecked_parts_cannot_restore() {
    check(
        include_str!("export_clients_cases/unchecked_parts_cannot_restore.pass.rs"),
        include_str!("export_clients_cases/unchecked_parts_cannot_restore.fail.rs"),
    );
}

/// A second end check would skip a trailing record rejected by the first.
#[test]
fn end_consumes_input() {
    check(
        include_str!("export_clients_cases/end_consumes_input.pass.rs"),
        include_str!("export_clients_cases/end_consumes_input.fail.rs"),
    );
}

/// There is no unframed reader constructor accepting a separate extent.
#[test]
fn input_requires_the_checkpoint() {
    check(
        include_str!("export_clients_cases/input_requires_the_checkpoint.pass.rs"),
        include_str!("export_clients_cases/input_requires_the_checkpoint.fail.rs"),
    );
}

/// Table storage is private and the admitted count cannot be reused.
#[test]
fn restore_consumes_table_records() {
    check(
        include_str!("export_clients_cases/restore_consumes_table_records.pass.rs"),
        include_str!("export_clients_cases/restore_consumes_table_records.fail.rs"),
    );
}

/// An arbitrary snapshot count is insufficient to publish a memory epoch.
#[test]
fn memory_epoch_requires_admission() {
    check(
        include_str!("export_clients_cases/memory_epoch_requires_admission.pass.rs"),
        include_str!("export_clients_cases/memory_epoch_requires_admission.fail.rs"),
    );
}

/// A caller cannot swap the payer between decoding and copying saved bytes.
#[test]
fn memory_holds_its_payer_through_copy() {
    check(
        include_str!("export_clients_cases/memory_holds_its_payer_through_copy.pass.rs"),
        include_str!("export_clients_cases/memory_holds_its_payer_through_copy.fail.rs"),
    );
}

/// Decoding a count alone cannot authorize the claimed interning history.
#[test]
fn wrapper_count_requires_admission() {
    check(
        include_str!("export_clients_cases/wrapper_count_requires_admission.pass.rs"),
        include_str!("export_clients_cases/wrapper_count_requires_admission.fail.rs"),
    );
}

/// A payload excludes unrelated reads until all its fields are committed.
#[test]
fn payload_borrows_the_admitted_reader() {
    check(
        include_str!("export_clients_cases/payload_borrows_the_admitted_reader.pass.rs"),
        include_str!("export_clients_cases/payload_borrows_the_admitted_reader.fail.rs"),
    );
}

/// The task cannot leave verification while the admitted table is live.
#[test]
fn pending_table_holds_its_verification_task() {
    check(
        include_str!("export_clients_cases/restore_consumes_table_records.pass.rs"),
        include_str!("export_clients_cases/pending_table_holds_its_verification_task.fail.rs"),
    );
}

/// An encoded segment cannot replace the module's extent with a partial one.
#[test]
fn declaration_supplies_the_extent() {
    check(
        include_str!("export_clients_cases/declaration_supplies_the_extent.pass.rs"),
        include_str!("export_clients_cases/declaration_supplies_the_extent.fail.rs"),
    );
}

/// The reader's table payload cannot be committed independently of storage.
#[test]
fn table_owns_its_payload() {
    check(
        include_str!("export_clients_cases/restore_consumes_table_records.pass.rs"),
        include_str!("export_clients_cases/table_owns_its_payload.fail.rs"),
    );
}

/// Admission distinguishes memory pages from table elements and raw counts.
#[test]
fn restore_requires_declared_units() {
    check(
        include_str!("export_clients_cases/restore_requires_declared_units.pass.rs"),
        include_str!("export_clients_cases/restore_requires_declared_units.fail.rs"),
    );
    check(
        include_str!("export_clients_cases/restore_requires_declared_units.pass.rs"),
        include_str!("export_clients_cases/restore_requires_declared_units_2.fail.rs"),
    );
}
