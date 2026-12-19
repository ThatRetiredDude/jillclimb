//! Compile valid WebAssembly declarations and reject invalid clients.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Scratch binds both the host and the original exclusive budget loan.
#[test]
fn scratch_borrows_its_host() {
    check(
        include_str!("bounds_clients_cases/scratch_borrows_its_host.pass.rs"),
        include_str!("bounds_clients_cases/scratch_borrows_its_host.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/scratch_borrows_its_host.pass.rs"),
        include_str!("bounds_clients_cases/scratch_borrows_its_host_2.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/scratch_borrows_its_host.pass.rs"),
        include_str!("bounds_clients_cases/scratch_borrows_its_host_3.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/scratch_borrows_its_host.pass.rs"),
        include_str!("bounds_clients_cases/scratch_borrows_its_host_4.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/scratch_borrows_its_host.pass.rs"),
        include_str!("bounds_clients_cases/scratch_borrows_its_host_5.fail.rs"),
    );
}

/// Placing a validation row cannot publish the padding as a live stamp.
#[test]
fn placement_requires_an_occupied_row() {
    check(
        include_str!("bounds_clients_cases/placement_requires_an_occupied_row.pass.rs"),
        include_str!("bounds_clients_cases/placement_requires_an_occupied_row.fail.rs"),
    );
}

/// Sealing executable bytes removes access to the host's writable buffer.
#[test]
fn immutable_binary() {
    check(
        include_str!("bounds_clients_cases/immutable_binary.pass.rs"),
        include_str!("bounds_clients_cases/immutable_binary.fail.rs"),
    );
}

/// A checked loan cannot redirect a function to an unvalidated body.
#[test]
fn immutable_functions() {
    check(
        include_str!("bounds_clients_cases/immutable_functions.pass.rs"),
        include_str!("bounds_clients_cases/immutable_functions.fail.rs"),
    );
}

/// A checked function table cannot stand in for the exported name table.
#[test]
fn named_entry_regions() {
    check(
        include_str!("bounds_clients_cases/named_entry_regions.pass.rs"),
        include_str!("bounds_clients_cases/named_entry_regions.fail.rs"),
    );
}

/// A validated exported name cannot attest to an imported binding.
#[test]
fn import_regions() {
    check(
        include_str!("bounds_clients_cases/import_regions.pass.rs"),
        include_str!("bounds_clients_cases/import_regions.fail.rs"),
    );
}

/// A table of branch records cannot be sealed as executable bytes.
#[test]
fn branch_regions() {
    check(
        include_str!("bounds_clients_cases/branch_regions.pass.rs"),
        include_str!("bounds_clients_cases/branch_regions.fail.rs"),
    );
}

/// Interning cannot rewrite the declarations it compares.
#[test]
fn immutable_type_declarations() {
    check(
        include_str!("bounds_clients_cases/immutable_type_declarations.pass.rs"),
        include_str!("bounds_clients_cases/immutable_type_declarations.fail.rs"),
    );
}

/// A table cannot acquire memory limits, even if the minimum fits both types.
#[test]
fn distinct_units() {
    check(
        include_str!("bounds_clients_cases/distinct_units.pass.rs"),
        include_str!("bounds_clients_cases/distinct_units.fail.rs"),
    );
}

/// Shared memory requires a maximum and there is no shared table constructor.
#[test]
fn shared_limits() {
    check(
        include_str!("bounds_clients_cases/shared_limits.pass.rs"),
        include_str!("bounds_clients_cases/shared_limits.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/shared_limits.pass.rs"),
        include_str!("bounds_clients_cases/shared_limits_2.fail.rs"),
    );
}

/// Editing a parsed declaration cannot bypass minimum and maximum ordering.
#[test]
fn immutable_bounds() {
    check(
        include_str!("bounds_clients_cases/immutable_bounds.pass.rs"),
        include_str!("bounds_clients_cases/immutable_bounds.fail.rs"),
    );
}

/// A client cannot change the source or cursor under a section reader.
#[test]
fn protected_cursor() {
    check(
        include_str!("bounds_clients_cases/protected_cursor.pass.rs"),
        include_str!("bounds_clients_cases/protected_cursor.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/protected_cursor.pass.rs"),
        include_str!("bounds_clients_cases/protected_cursor_2.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/protected_cursor.pass.rs"),
        include_str!("bounds_clients_cases/protected_cursor_3.fail.rs"),
    );
}

/// A parser cannot replace the measured limits with an empty summary.
#[test]
fn cannot_publish_unchecked_image() {
    check(
        include_str!("bounds_clients_cases/cannot_publish_unchecked_image.pass.rs"),
        include_str!("bounds_clients_cases/cannot_publish_unchecked_image.fail.rs"),
    );
}

/// The source cannot change after the allocation bounds have been derived.
#[test]
fn cannot_replace_checked_image() {
    check(
        include_str!("bounds_clients_cases/cannot_replace_checked_image.pass.rs"),
        include_str!("bounds_clients_cases/cannot_replace_checked_image.fail.rs"),
    );
}

/// A body and its locals cannot be replaced independently of the checked slot.
#[test]
fn function_slots() {
    check(
        include_str!("bounds_clients_cases/function_slots.pass.rs"),
        include_str!("bounds_clients_cases/function_slots.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/function_slots.pass.rs"),
        include_str!("bounds_clients_cases/function_slots_2.fail.rs"),
    );
    check(
        include_str!("bounds_clients_cases/function_slots.pass.rs"),
        include_str!("bounds_clients_cases/function_slots_3.fail.rs"),
    );
}

/// Store-funded validation cannot report cancellation as a rejected binary.
#[test]
fn funded_rejection() {
    check(
        include_str!("bounds_clients_cases/funded_rejection.pass.rs"),
        include_str!("bounds_clients_cases/funded_rejection.fail.rs"),
    );
}

/// Module admission cannot silently classify lost storage as a policy denial.
#[test]
fn checked_admission() {
    check(
        include_str!("bounds_clients_cases/checked_admission.pass.rs"),
        include_str!("bounds_clients_cases/checked_admission.fail.rs"),
    );
}

/// An element must use the operand tracked by the instruction walk.
#[test]
fn element_operand() {
    check(
        include_str!("bounds_clients_cases/element_operand.pass.rs"),
        include_str!("bounds_clients_cases/element_operand.fail.rs"),
    );
}

/// An expression builder cannot erase the global reads seen by its walk.
#[test]
fn expression_inputs() {
    check(
        include_str!("bounds_clients_cases/expression_inputs.pass.rs"),
        include_str!("bounds_clients_cases/expression_inputs.fail.rs"),
    );
}

/// A segment's decoded target cannot lose its global dependencies.
#[test]
fn segment_inputs() {
    check(
        include_str!("bounds_clients_cases/segment_inputs.pass.rs"),
        include_str!("bounds_clients_cases/segment_inputs.fail.rs"),
    );
}

/// An exported name cannot attest to a global's mutability or initializer.
#[test]
fn global_regions() {
    check(
        include_str!("bounds_clients_cases/global_regions.pass.rs"),
        include_str!("bounds_clients_cases/global_regions.fail.rs"),
    );
}

/// Returning a validated image consumes the last opportunity to request credit.
#[test]
fn closed_funding() {
    check(
        include_str!("bounds_clients_cases/closed_funding.pass.rs"),
        include_str!("bounds_clients_cases/closed_funding.fail.rs"),
    );
}

/// The caller may replace a source piece only after releasing the parsed image.
#[test]
fn parsed_borrows_original_pieces() {
    check(
        include_str!("bounds_clients_cases/parsed_borrows_original_pieces.pass.rs"),
        include_str!("bounds_clients_cases/parsed_borrows_original_pieces.fail.rs"),
    );
}

/// A global import cannot be issued without its place in the declaration column.
#[test]
fn positioned_global_imports() {
    check(
        include_str!("bounds_clients_cases/positioned_global_imports.pass.rs"),
        include_str!("bounds_clients_cases/positioned_global_imports.fail.rs"),
    );
}

/// An image cannot restart validation detached from its tag declarations.
#[test]
fn bound_declarations() {
    check(
        include_str!("bounds_clients_cases/bound_declarations.pass.rs"),
        include_str!("bounds_clients_cases/bound_declarations.fail.rs"),
    );
}

/// A host type row has no provisional zero comparison cost.
#[test]
fn group_bytes_are_nonzero() {
    check(
        include_str!("bounds_clients_cases/group_bytes_are_nonzero.pass.rs"),
        include_str!("bounds_clients_cases/group_bytes_are_nonzero.fail.rs"),
    );
}

/// Closing a checked branch consumes the only writable link.
#[test]
fn branch_edits_end_on_close() {
    check(
        include_str!("bounds_clients_cases/branch_edits_end_on_close.pass.rs"),
        include_str!("bounds_clients_cases/branch_edits_end_on_close.fail.rs"),
    );
}
