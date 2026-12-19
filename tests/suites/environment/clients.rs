//! Paired external clients for the minimal scope provider contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A scope provider grants no other host services.
#[test]
fn storage_does_not_imply_ambient_authority() {
    check(
        include_str!("clients_cases/storage_does_not_imply_ambient_authority.pass.rs"),
        include_str!("clients_cases/storage_does_not_imply_ambient_authority.fail.rs"),
    );
}

/// Admission requires a provider selector. A cancellation signal on its own
/// is sufficient for binding access but cannot grant storage.
#[test]
fn cancellation_cannot_select_storage() {
    check(
        include_str!("clients_cases/cancellation_cannot_select_storage.pass.rs"),
        include_str!("clients_cases/cancellation_cannot_select_storage.fail.rs"),
    );
}

/// A standalone provider may lend its request to another thread even before
/// the first poll. Capturing thread-local state in that future is rejected.
#[test]
fn pending_scope_requests_must_be_send() {
    check(
        include_str!("clients_cases/pending_scope_requests_must_be_send.pass.rs"),
        include_str!("clients_cases/pending_scope_requests_must_be_send.fail.rs"),
    );
}

/// Read-only slots cannot satisfy the exclusive storage contract.
#[test]
fn a_shared_slice_cannot_back_the_arena() {
    check(
        include_str!("clients_cases/a_shared_slice_cannot_back_the_arena.pass.rs"),
        include_str!("clients_cases/a_shared_slice_cannot_back_the_arena.fail.rs"),
    );
}

/// A module receiver lookup has no callee and cannot be stored as a function scope.
#[test]
fn receiver_lookup_cannot_replace_a_function_scope() {
    check(
        include_str!("clients_cases/receiver_lookup_cannot_replace_a_function_scope.pass.rs"),
        include_str!("clients_cases/receiver_lookup_cannot_replace_a_function_scope.fail.rs"),
    );
}

/// Aborting a prologue releases its slots. Neither name space issues
/// identities that could alias a later declaration in one of those slots.
#[test]
fn staged_names_cannot_be_used_as_live_ids() {
    check(
        include_str!("clients_cases/staged_names_cannot_be_used_as_live_ids.pass.rs"),
        include_str!("clients_cases/staged_names_cannot_be_used_as_live_ids.fail.rs"),
    );
    check(
        include_str!("clients_cases/staged_names_cannot_be_used_as_live_ids.pass.rs"),
        include_str!("clients_cases/staged_names_cannot_be_used_as_live_ids_2.fail.rs"),
    );
}

/// Related publication cannot replace the arena's own check with a callback.
#[test]
fn related_publication_requires_the_host_and_payer() {
    check(
        include_str!("clients_cases/related_publication_requires_the_host_and_payer.pass.rs"),
        include_str!("clients_cases/related_publication_requires_the_host_and_payer.fail.rs"),
    );
}

#[test]
fn a_trace_borrows_one_arena_and_can_relocate_it_only_once() {
    check(
        include_str!(
            "clients_cases/a_trace_borrows_one_arena_and_can_relocate_it_only_once.pass.rs"
        ),
        include_str!(
            "clients_cases/a_trace_borrows_one_arena_and_can_relocate_it_only_once.fail.rs"
        ),
    );
    check(
        include_str!(
            "clients_cases/a_trace_borrows_one_arena_and_can_relocate_it_only_once.pass.rs"
        ),
        include_str!(
            "clients_cases/a_trace_borrows_one_arena_and_can_relocate_it_only_once_2.fail.rs"
        ),
    );
}
