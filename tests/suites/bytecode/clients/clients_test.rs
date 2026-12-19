//! External clients of the verified program and its instruction records.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A constant index cannot address an instruction.
#[test]
fn jump_requires_target() {
    check(
        include_str!("clients_test_cases/jump_requires_target.pass.rs"),
        include_str!("clients_test_cases/jump_requires_target.fail.rs"),
    );
}

/// Only a register can receive the value loaded from a constant.
#[test]
fn load_requires_register() {
    check(
        include_str!("clients_test_cases/load_requires_register.pass.rs"),
        include_str!("clients_test_cases/load_requires_register.fail.rs"),
    );
}

/// Even an exclusive reference to a program cannot mutate verified bytes.
#[test]
fn packed_bytes_are_private() {
    check(
        include_str!("clients_test_cases/packed_bytes_are_private.pass.rs"),
        include_str!("clients_test_cases/packed_bytes_are_private.fail.rs"),
    );
}

/// A verified borrow cannot outlive the backing storage.
#[test]
fn verified_borrow_cannot_escape() {
    check(
        include_str!("clients_test_cases/verified_borrow_cannot_escape.pass.rs"),
        include_str!("clients_test_cases/verified_borrow_cannot_escape.fail.rs"),
    );
}

/// An unfinished builder cannot be supplied as a verified program.
#[test]
fn builder_is_not_executable() {
    check(
        include_str!("clients_test_cases/builder_is_not_executable.pass.rs"),
        include_str!("clients_test_cases/builder_is_not_executable.fail.rs"),
    );
}

/// An ordinary instruction cannot issue a patch.
#[test]
fn return_cannot_issue_patch() {
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/return_cannot_issue_patch.fail.rs"),
    );
}

/// Knowing the exact pending address conveys no permission to write there.
#[test]
fn address_cannot_resolve_patch() {
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/address_cannot_resolve_patch.fail.rs"),
    );
}

/// Resolving a patch consumes its handle even when the write fails.
#[test]
fn patch_is_single_use() {
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/patch_is_single_use.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/patch_is_single_use_2.fail.rs"),
    );
}

/// A writer cannot give out mutable builder access that would permit swapping
/// another program into the session while a patch is live.
#[test]
fn writer_keeps_exclusive_builder() {
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/writer_keeps_exclusive_builder.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/writer_keeps_exclusive_builder_2.pass.rs"),
        include_str!("clients_test_cases/writer_keeps_exclusive_builder_2.fail.rs"),
    );
}

/// A nested writer with the same host and instruction may only resolve
/// its own patch. The enclosing callback can return an unrelated borrow.
#[test]
fn nested_writers_have_distinct_identities() {
    check(
        include_str!("clients_test_cases/nested_writers_have_distinct_identities.pass.rs"),
        include_str!("clients_test_cases/nested_writers_have_distinct_identities.fail.rs"),
    );
}

/// Only an ordinary address can leave a scope. A patch cannot survive
/// into a sibling session, even with the same builder.
#[test]
fn sibling_sessions_cannot_share_a_patch() {
    check(
        include_str!("clients_test_cases/sibling_sessions_cannot_share_a_patch.pass.rs"),
        include_str!("clients_test_cases/sibling_sessions_cannot_share_a_patch.fail.rs"),
    );
}

/// The builder has no second write path that bypasses the session and handle.
#[test]
fn builder_cannot_patch_raw_address() {
    check(
        include_str!("clients_test_cases/return_cannot_issue_patch.pass.rs"),
        include_str!("clients_test_cases/builder_cannot_patch_raw_address.fail.rs"),
    );
}

/// Even verifier clients cannot replace confirmed storage with raw bytes.
#[test]
fn cannot_skip_view_confirmation() {
    check(
        include_str!("clients_test_cases/cannot_skip_view_confirmation.pass.rs"),
        include_str!("clients_test_cases/cannot_skip_view_confirmation.fail.rs"),
    );
}

/// Verification and retention cannot write through a confirmed view.
#[test]
fn published_bytes_are_read_only() {
    check(
        include_str!("clients_test_cases/published_bytes_are_read_only.pass.rs"),
        include_str!("clients_test_cases/published_bytes_are_read_only.fail.rs"),
    );
}

/// Execution cannot bypass checked reads via an infallible storage borrow.
#[test]
fn published_reads_can_fail() {
    check(
        include_str!("clients_test_cases/published_reads_can_fail.pass.rs"),
        include_str!("clients_test_cases/published_reads_can_fail.fail.rs"),
    );
}

/// The prepared view excludes mutation until the host's read view is checked.
#[test]
fn cannot_edit_prepared_bytes() {
    check(
        include_str!("clients_test_cases/cannot_edit_prepared_bytes.pass.rs"),
        include_str!("clients_test_cases/cannot_edit_prepared_bytes.fail.rs"),
    );
}

/// The table counts admitted with their offsets cannot change afterward.
#[test]
fn packed_layout_is_immutable() {
    check(
        include_str!("clients_test_cases/packed_layout_is_immutable.pass.rs"),
        include_str!("clients_test_cases/packed_layout_is_immutable.fail.rs"),
    );
}

/// Traversal costs cannot fall below the fixed charge for the table layout.
#[test]
fn fixed_cost_cannot_be_discarded() {
    check(
        include_str!("clients_test_cases/fixed_cost_cannot_be_discarded.pass.rs"),
        include_str!("clients_test_cases/fixed_cost_cannot_be_discarded.fail.rs"),
    );
}

/// Restored, compiled and duplicated code cannot outlive its refundable storage.
#[test]
fn reserved_program_owns_its_charge() {
    check(
        include_str!("clients_test_cases/reserved_program_owns_its_charge.pass.rs"),
        include_str!("clients_test_cases/reserved_program_owns_its_charge.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/reserved_program_owns_its_charge_2.pass.rs"),
        include_str!("clients_test_cases/reserved_program_owns_its_charge_2.fail.rs"),
    );
}

/// A cache writer borrows one view and cannot publish an owned program.
#[test]
fn cache_writer_cannot_finish() {
    check(
        include_str!("clients_test_cases/cache_writer_cannot_finish.pass.rs"),
        include_str!("clients_test_cases/cache_writer_cannot_finish.fail.rs"),
    );
}

/// Even the cache writer cannot substitute storage before verification.
#[test]
fn cache_storage_is_private() {
    check(
        include_str!("clients_test_cases/cache_storage_is_private.pass.rs"),
        include_str!("clients_test_cases/cache_storage_is_private.fail.rs"),
    );
}

/// A provider may own a static slice. Its builder cannot take over
/// an emission in progress, even with the same host and buffer types.
#[test]
fn owned_builder_cannot_replace_borrowed_view() {
    check(
        include_str!("clients_test_cases/owned_builder_cannot_replace_borrowed_view.pass.rs"),
        include_str!("clients_test_cases/owned_builder_cannot_replace_borrowed_view.fail.rs"),
    );
}

/// A bare budget grants no proof that the image remains funded.
#[test]
fn finish_requires_storage() {
    check(
        include_str!("clients_test_cases/finish_requires_storage.pass.rs"),
        include_str!("clients_test_cases/finish_requires_storage.fail.rs"),
    );
}

/// Compiler teardown cannot take a funded program past the final cancellation check.
#[test]
fn assembly_requires_publication() {
    check(
        include_str!("clients_test_cases/assembly_requires_publication.pass.rs"),
        include_str!("clients_test_cases/assembly_requires_publication.fail.rs"),
    );
}

/// Writing a literal cannot refund the storage of an earlier program.
#[test]
fn literal_work_cannot_refund() {
    check(
        include_str!("clients_test_cases/literal_work_cannot_refund.pass.rs"),
        include_str!("clients_test_cases/literal_work_cannot_refund.fail.rs"),
    );
}

/// Old class records migrate only when the complete image is sealed.
/// The callback cannot substitute another budget or repeat the pass.
#[test]
fn migration_belongs_to_assembly() {
    check(
        include_str!("clients_test_cases/migration_belongs_to_assembly.pass.rs"),
        include_str!("clients_test_cases/migration_belongs_to_assembly.fail.rs"),
    );
}

/// One paid pass cannot cover two images.
#[test]
fn migration_is_single_use() {
    check(
        include_str!("clients_test_cases/migration_is_single_use.pass.rs"),
        include_str!("clients_test_cases/migration_is_single_use.fail.rs"),
    );
}

/// The meter, the extent and the mode are one admission.
#[test]
fn migration_keeps_its_budget_and_layout() {
    check(
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout.pass.rs"),
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout.pass.rs"),
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout_2.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout.pass.rs"),
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout_3.fail.rs"),
    );
    check(
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout.pass.rs"),
        include_str!("clients_test_cases/migration_keeps_its_budget_and_layout_4.fail.rs"),
    );
}
