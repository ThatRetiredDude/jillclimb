//! Admission and publication of the saved WebAssembly fuel balance.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A task cannot keep its credit while switching cancellation and import authority.
#[test]
fn persistent_host() {
    check(
        include_str!("clients_cases/persistent_host.pass.rs"),
        include_str!("clients_cases/persistent_host.fail.rs"),
    );
}

/// An existing task cannot re-enter verification or replace the balance
/// checked on entry with an unchecked value at publication.
#[test]
fn restore_does_not_accept_replacement_credit() {
    check(
        include_str!("clients_cases/restore_does_not_accept_replacement_credit.pass.rs"),
        include_str!("clients_cases/restore_does_not_accept_replacement_credit.fail.rs"),
    );
    check(
        include_str!("clients_cases/restore_does_not_accept_replacement_credit.pass.rs"),
        include_str!("clients_cases/restore_does_not_accept_replacement_credit_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/restore_does_not_accept_replacement_credit.pass.rs"),
        include_str!("clients_cases/restore_does_not_accept_replacement_credit_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/restore_does_not_accept_replacement_credit.pass.rs"),
        include_str!("clients_cases/restore_does_not_accept_replacement_credit_4.fail.rs"),
    );
}

/// Memory and table extents cannot retain a separate reservation across
/// a fuel wait or remove initialized cells without updating their charge.
#[test]
fn published_extent() {
    check(
        include_str!("clients_cases/published_extent.pass.rs"),
        include_str!("clients_cases/published_extent.fail.rs"),
    );
    check(
        include_str!("clients_cases/published_extent.pass.rs"),
        include_str!("clients_cases/published_extent_2.fail.rs"),
    );
}

/// Extracting the raw equality index removes authority to stage the import.
#[test]
fn wrapped_import_requires_issuer() {
    check(
        include_str!("clients_cases/wrapped_import_requires_issuer.pass.rs"),
        include_str!("clients_cases/wrapped_import_requires_issuer.fail.rs"),
    );
}

/// Issued wrappers cannot move between payers at the same ordinal or
/// escape to the host during an unacknowledged append.
#[test]
fn unpublished_payloads() {
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_7.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_payloads.pass.rs"),
        include_str!("clients_cases/unpublished_payloads_8.fail.rs"),
    );
}

/// Scratch capacity must never become credit toward a live list's next growth.
#[test]
fn live_lists_cannot_grow_as_restore_scratch() {
    check(
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch.pass.rs"),
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch.pass.rs"),
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch.pass.rs"),
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch.pass.rs"),
        include_str!("clients_cases/live_lists_cannot_grow_as_restore_scratch_4.fail.rs"),
    );
}

/// Host views are fallible; a caller cannot assign a new issued extent.
#[test]
fn list_views_require_acceptance() {
    check(
        include_str!("clients_cases/list_views_require_acceptance.pass.rs"),
        include_str!("clients_cases/list_views_require_acceptance.fail.rs"),
    );
    check(
        include_str!("clients_cases/list_views_require_acceptance.pass.rs"),
        include_str!("clients_cases/list_views_require_acceptance_2.fail.rs"),
    );
}

/// Only a stack may select and remove its last row.
#[test]
fn uncounted_rows_cannot_be_popped() {
    check(
        include_str!("clients_cases/uncounted_rows_cannot_be_popped.pass.rs"),
        include_str!("clients_cases/uncounted_rows_cannot_be_popped.fail.rs"),
    );
}

/// A converted grant can enter only an acknowledged slot of a batch.
#[test]
fn import_publication() {
    check(
        include_str!("clients_cases/import_publication.pass.rs"),
        include_str!("clients_cases/import_publication.fail.rs"),
    );
    check(
        include_str!("clients_cases/import_publication.pass.rs"),
        include_str!("clients_cases/import_publication_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/import_publication.pass.rs"),
        include_str!("clients_cases/import_publication_3.fail.rs"),
    );
}

/// Retiring even an abandoned collection needs its payer and can fail.
#[test]
fn checked_truncation() {
    check(
        include_str!("clients_cases/checked_truncation.pass.rs"),
        include_str!("clients_cases/checked_truncation.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_truncation.pass.rs"),
        include_str!("clients_cases/checked_truncation_2.fail.rs"),
    );
}

/// A mutable view is fallible and the original host buffer is private.
#[test]
fn checked_writable_borrow() {
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_writable_borrow.pass.rs"),
        include_str!("clients_cases/checked_writable_borrow_6.fail.rs"),
    );
}

/// Cell initialization cannot edit either prefix or supply a different range.
#[test]
fn publication_borrows_both_prefixes() {
    check(
        include_str!("clients_cases/publication_borrows_both_prefixes.pass.rs"),
        include_str!("clients_cases/publication_borrows_both_prefixes.fail.rs"),
    );
    check(
        include_str!("clients_cases/publication_borrows_both_prefixes.pass.rs"),
        include_str!("clients_cases/publication_borrows_both_prefixes_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/publication_borrows_both_prefixes.pass.rs"),
        include_str!("clients_cases/publication_borrows_both_prefixes_3.fail.rs"),
    );
    // A plain decoded value cannot implicitly grant field write access.
    check(
        include_str!("clients_cases/publication_borrows_both_prefixes.pass.rs"),
        include_str!("clients_cases/publication_borrows_both_prefixes_4.fail.rs"),
    );
}

#[test]
fn published_payload_requires_mutable_header() {
    check(
        include_str!("clients_cases/published_payload_requires_mutable_header.pass.rs"),
        include_str!("clients_cases/published_payload_requires_mutable_header.fail.rs"),
    );
    check(
        include_str!("clients_cases/published_payload_requires_mutable_header.pass.rs"),
        include_str!("clients_cases/published_payload_requires_mutable_header_2.fail.rs"),
    );
}

/// Published wrapped references and tags cannot be removed or replaced.
#[test]
fn registry_keeps_published_indices() {
    check(
        include_str!("clients_cases/registry_keeps_published_indices.pass.rs"),
        include_str!("clients_cases/registry_keeps_published_indices.fail.rs"),
    );
    check(
        include_str!("clients_cases/registry_keeps_published_indices.pass.rs"),
        include_str!("clients_cases/registry_keeps_published_indices_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/registry_keeps_published_indices.pass.rs"),
        include_str!("clients_cases/registry_keeps_published_indices_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/registry_keeps_published_indices.pass.rs"),
        include_str!("clients_cases/registry_keeps_published_indices_4.fail.rs"),
    );
}

/// Replacing a live operand cannot bypass the payer or return a mutable row.
#[test]
fn live_operand_write() {
    check(
        include_str!("clients_cases/live_operand_write.pass.rs"),
        include_str!("clients_cases/live_operand_write.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_operand_write_2.pass.rs"),
        include_str!("clients_cases/live_operand_write_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_operand_write.pass.rs"),
        include_str!("clients_cases/live_operand_write_3.fail.rs"),
    );
}

/// An exact-size block never exposes the unchecked host view.
#[test]
fn checked_block_read() {
    check(
        include_str!("clients_cases/checked_block_read.pass.rs"),
        include_str!("clients_cases/checked_block_read.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_block_read.pass.rs"),
        include_str!("clients_cases/checked_block_read_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/checked_block_read.pass.rs"),
        include_str!("clients_cases/checked_block_read_3.fail.rs"),
    );
}

/// Pending operations cannot be edited in place or selected out of order.
#[test]
fn pending_operations_are_lifo() {
    check(
        include_str!("clients_cases/pending_operations_are_lifo.pass.rs"),
        include_str!("clients_cases/pending_operations_are_lifo.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_operations_are_lifo.pass.rs"),
        include_str!("clients_cases/pending_operations_are_lifo_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_operations_are_lifo.pass.rs"),
        include_str!("clients_cases/pending_operations_are_lifo_3.fail.rs"),
    );
}

/// A jump cannot replace the owner of the active frame through a mutable borrow.
#[test]
fn frame_edits_are_limited_to_jumps() {
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_7.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_8.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_9.fail.rs"),
    );
    check(
        include_str!("clients_cases/frame_edits_are_limited_to_jumps.pass.rs"),
        include_str!("clients_cases/frame_edits_are_limited_to_jumps_10.fail.rs"),
    );
}

/// A host value loan cannot discard the payer or expose an unchecked range.
#[test]
fn paying_operand_loan() {
    check(
        include_str!("clients_cases/paying_operand_loan.pass.rs"),
        include_str!("clients_cases/paying_operand_loan.fail.rs"),
    );
    check(
        include_str!("clients_cases/paying_operand_loan.pass.rs"),
        include_str!("clients_cases/paying_operand_loan_2.fail.rs"),
    );
}

/// Issuing a record selects its own payload, never a caller's field range.
#[test]
fn whole_exception() {
    check(
        include_str!("clients_cases/whole_exception.pass.rs"),
        include_str!("clients_cases/whole_exception.fail.rs"),
    );
}

/// A suspended visitor must handle a malformed operand extent.
#[test]
fn operand_view_is_checked() {
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_view_is_checked.pass.rs"),
        include_str!("clients_cases/operand_view_is_checked_7.fail.rs"),
    );
}

/// Dropping a segment cannot redirect its stored offset or restore its length.
#[test]
fn segment_offsets_are_immutable() {
    check(
        include_str!("clients_cases/segment_offsets_are_immutable.pass.rs"),
        include_str!("clients_cases/segment_offsets_are_immutable.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_offsets_are_immutable.pass.rs"),
        include_str!("clients_cases/segment_offsets_are_immutable_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_offsets_are_immutable.pass.rs"),
        include_str!("clients_cases/segment_offsets_are_immutable_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_offsets_are_immutable.pass.rs"),
        include_str!("clients_cases/segment_offsets_are_immutable_4.fail.rs"),
    );
}

/// Data availability cannot be rewritten or used as an element offset.
#[test]
fn data_segments_have_no_mutable_span() {
    check(
        include_str!("clients_cases/data_segments_have_no_mutable_span.pass.rs"),
        include_str!("clients_cases/data_segments_have_no_mutable_span.fail.rs"),
    );
    check(
        include_str!("clients_cases/data_segments_have_no_mutable_span.pass.rs"),
        include_str!("clients_cases/data_segments_have_no_mutable_span_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/data_segments_have_no_mutable_span.pass.rs"),
        include_str!("clients_cases/data_segments_have_no_mutable_span_3.fail.rs"),
    );
}

/// A positioned row cannot be copied from a peer or appended at another index.
#[test]
fn segment_replay() {
    check(
        include_str!("clients_cases/segment_replay.pass.rs"),
        include_str!("clients_cases/segment_replay.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_replay.pass.rs"),
        include_str!("clients_cases/segment_replay_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_replay_3.pass.rs"),
        include_str!("clients_cases/segment_replay_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_replay_3.pass.rs"),
        include_str!("clients_cases/segment_replay_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_replay_5.pass.rs"),
        include_str!("clients_cases/segment_replay_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/segment_replay_5.pass.rs"),
        include_str!("clients_cases/segment_replay_6.fail.rs"),
    );
}

/// A saved row cannot be reissued, and a depth cannot replace a ticket.
#[test]
fn callbacks_require_tickets() {
    check(
        include_str!("clients_cases/callbacks_require_tickets.pass.rs"),
        include_str!("clients_cases/callbacks_require_tickets.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_tickets.pass.rs"),
        include_str!("clients_cases/callbacks_require_tickets_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_tickets.pass.rs"),
        include_str!("clients_cases/callbacks_require_tickets_3.fail.rs"),
    );
}

/// A callback must be retired before removal, including on cancellation.
#[test]
fn callbacks_require_revocation() {
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_7.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_8.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_require_revocation.pass.rs"),
        include_str!("clients_cases/callbacks_require_revocation_9.fail.rs"),
    );
}

/// A flat offset cannot grant write access across record boundaries.
#[test]
fn writes_require_a_record() {
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_a_record.pass.rs"),
        include_str!("clients_cases/writes_require_a_record_6.fail.rs"),
    );
}

/// A label lookup cannot bypass the issued position or choose its own slot.
#[test]
fn labels_require_an_issued_position() {
    check(
        include_str!("clients_cases/labels_require_an_issued_position.pass.rs"),
        include_str!("clients_cases/labels_require_an_issued_position.fail.rs"),
    );
    check(
        include_str!("clients_cases/labels_require_an_issued_position.pass.rs"),
        include_str!("clients_cases/labels_require_an_issued_position_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/labels_require_an_issued_position.pass.rs"),
        include_str!("clients_cases/labels_require_an_issued_position_3.fail.rs"),
    );
}

/// Both owners stay borrowed until the write consumes its permit.
#[test]
fn record_write_borrows_both_owners() {
    check(
        include_str!("clients_cases/record_write_borrows_both_owners.pass.rs"),
        include_str!("clients_cases/record_write_borrows_both_owners.fail.rs"),
    );
    check(
        include_str!("clients_cases/record_write_borrows_both_owners.pass.rs"),
        include_str!("clients_cases/record_write_borrows_both_owners_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/record_write_borrows_both_owners.pass.rs"),
        include_str!("clients_cases/record_write_borrows_both_owners_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/record_write_borrows_both_owners.pass.rs"),
        include_str!("clients_cases/record_write_borrows_both_owners_4.fail.rs"),
    );
}

/// A sealed block cannot grow by replacing or forgetting its charge.
#[test]
fn the_payer_stays_with_the_block() {
    check(
        include_str!("clients_cases/the_payer_stays_with_the_block.pass.rs"),
        include_str!("clients_cases/the_payer_stays_with_the_block.fail.rs"),
    );
    check(
        include_str!("clients_cases/the_payer_stays_with_the_block.pass.rs"),
        include_str!("clients_cases/the_payer_stays_with_the_block_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/the_payer_stays_with_the_block.pass.rs"),
        include_str!("clients_cases/the_payer_stays_with_the_block_3.fail.rs"),
    );
}

/// Even after the fuel wait consumes the access, the checked destination
/// holds the task borrow until the last write.
#[test]
fn a_block_write_keeps_its_payer_borrowed() {
    check(
        include_str!("clients_cases/a_block_write_keeps_its_payer_borrowed.pass.rs"),
        include_str!("clients_cases/a_block_write_keeps_its_payer_borrowed.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_block_write_keeps_its_payer_borrowed.pass.rs"),
        include_str!("clients_cases/a_block_write_keeps_its_payer_borrowed_2.fail.rs"),
    );
}

/// A segment cell cannot be rebound to another guest index by its reader.
#[test]
fn segment_cell_position() {
    check(
        include_str!("clients_cases/segment_cell_position.pass.rs"),
        include_str!("clients_cases/segment_cell_position.fail.rs"),
    );
}

/// Element publication cannot admit a numeric value.
#[test]
fn segment_cell_kind() {
    check(
        include_str!("clients_cases/segment_cell_kind.pass.rs"),
        include_str!("clients_cases/segment_cell_kind.fail.rs"),
    );
}

/// Only reserved controls can supply the payer for an empty operand stack.
#[test]
fn first_reservation_requires_controls() {
    check(
        include_str!("clients_cases/first_reservation_requires_controls.pass.rs"),
        include_str!("clients_cases/first_reservation_requires_controls.fail.rs"),
    );
}

/// Raw appends cannot publish a live control or fabricate its empty slot.
#[test]
fn unissued_controls_stay_private() {
    check(
        include_str!("clients_cases/unissued_controls_stay_private.pass.rs"),
        include_str!("clients_cases/unissued_controls_stay_private.fail.rs"),
    );
    check(
        include_str!("clients_cases/unissued_controls_stay_private.pass.rs"),
        include_str!("clients_cases/unissued_controls_stay_private_2.fail.rs"),
    );
}

/// Reserved capacity cannot be initialized without consulting its payer.
#[test]
fn no_unfunded_append() {
    check(
        include_str!("clients_cases/no_unfunded_append.pass.rs"),
        include_str!("clients_cases/no_unfunded_append.fail.rs"),
    );
}

/// Only complete initialization can commit the original reservation.
#[test]
fn initial_block_borrows_one_payer() {
    check(
        include_str!("clients_cases/initial_block_borrows_one_payer.pass.rs"),
        include_str!("clients_cases/initial_block_borrows_one_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/initial_block_borrows_one_payer.pass.rs"),
        include_str!("clients_cases/initial_block_borrows_one_payer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/initial_block_borrows_one_payer.pass.rs"),
        include_str!("clients_cases/initial_block_borrows_one_payer_3.fail.rs"),
    );
}

/// A provisional table has no independently selectable cancellation source.
#[test]
fn staging_cannot_substitute_a_reader_check() {
    check(
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check.pass.rs"),
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check.fail.rs"),
    );
    check(
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check.pass.rs"),
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check.pass.rs"),
        include_str!("clients_cases/staging_cannot_substitute_a_reader_check_3.fail.rs"),
    );
}

/// A decoder keeps its task and live operand depth until its last pop.
#[test]
fn input_loan_keeps_payer() {
    check(
        include_str!("clients_cases/input_loan_keeps_payer.pass.rs"),
        include_str!("clients_cases/input_loan_keeps_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/input_loan_keeps_payer.pass.rs"),
        include_str!("clients_cases/input_loan_keeps_payer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/input_loan_keeps_payer.pass.rs"),
        include_str!("clients_cases/input_loan_keeps_payer_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/input_loan_keeps_payer.pass.rs"),
        include_str!("clients_cases/input_loan_keeps_payer_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/input_loan_keeps_payer.pass.rs"),
        include_str!("clients_cases/input_loan_keeps_payer_5.fail.rs"),
    );
}

/// Only a selected header can define the extent of an exception payload.
#[test]
fn payload_requires_selection() {
    check(
        include_str!("clients_cases/payload_requires_selection.pass.rs"),
        include_str!("clients_cases/payload_requires_selection.fail.rs"),
    );
}

/// Empty buffer constructors cannot replace the payer's source or discard its stop.
#[test]
fn bound_constructor() {
    check(
        include_str!("clients_cases/bound_constructor.pass.rs"),
        include_str!("clients_cases/bound_constructor.fail.rs"),
    );
    check(
        include_str!("clients_cases/bound_constructor.pass.rs"),
        include_str!("clients_cases/bound_constructor_2.fail.rs"),
    );
}

/// A flat read keeps its paying task until the last use of the payload.
#[test]
fn record_reads_hold_the_payer() {
    check(
        include_str!("clients_cases/record_reads_hold_the_payer.pass.rs"),
        include_str!("clients_cases/record_reads_hold_the_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/record_reads_hold_the_payer.pass.rs"),
        include_str!("clients_cases/record_reads_hold_the_payer_2.fail.rs"),
    );
}

/// Only a new insertion supplies the one-use right to revoke an
/// interrupted wrapper. Its address alone cannot make another grant.
#[test]
fn wrapper_issue() {
    check(
        include_str!("clients_cases/wrapper_issue.pass.rs"),
        include_str!("clients_cases/wrapper_issue.fail.rs"),
    );
    check(
        include_str!("clients_cases/wrapper_issue.pass.rs"),
        include_str!("clients_cases/wrapper_issue_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/wrapper_issue.pass.rs"),
        include_str!("clients_cases/wrapper_issue_3.fail.rs"),
    );
}
