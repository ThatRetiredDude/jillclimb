//! Compile the authorization boundaries used by the module dispatcher.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither the heap slots nor the queue may change during a delivery.
#[test]
fn import_delivery_exclusively_borrows_its_destination() {
    check(
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination.pass.rs"),
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination.fail.rs"),
    );
    check(
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination.pass.rs"),
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination.pass.rs"),
        include_str!("clients_cases/import_delivery_exclusively_borrows_its_destination_3.fail.rs"),
    );
}

/// Initialized scratch cannot swap its registry, reopen arbitrary slots,
/// or lend mutable storage back to evaluation.
#[test]
fn scratch_keeps_its_registry_and_layout() {
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout.pass.rs"),
        include_str!("clients_cases/scratch_keeps_its_registry_and_layout_7.fail.rs"),
    );
}

/// Evaluation cannot outlive or reopen linked host scratch.
#[test]
fn retained_graph_holds_its_original_storage() {
    check(
        include_str!("clients_cases/retained_graph_holds_its_original_storage.pass.rs"),
        include_str!("clients_cases/retained_graph_holds_its_original_storage.fail.rs"),
    );
}

/// A raw cache hit cannot skip dependency resolution or reuse an earlier grant.
#[test]
fn cached_dispatch_requires_fresh_authorization() {
    check(
        include_str!("clients_cases/cached_dispatch_requires_fresh_authorization.pass.rs"),
        include_str!("clients_cases/cached_dispatch_requires_fresh_authorization.fail.rs"),
    );
    check(
        include_str!("clients_cases/cached_dispatch_requires_fresh_authorization.pass.rs"),
        include_str!("clients_cases/cached_dispatch_requires_fresh_authorization_2.fail.rs"),
    );
}

/// The dispatcher cannot retain a proof beyond the registry and loader.
#[test]
fn cache_authority_cannot_escape() {
    check(
        include_str!("clients_cases/cache_authority_cannot_escape.pass.rs"),
        include_str!("clients_cases/cache_authority_cannot_escape.fail.rs"),
    );
}

/// Dispatch cannot replace the module graph after the loader has approved it.
#[test]
fn cached_grant_holds_the_checked_graph() {
    check(
        include_str!("clients_cases/cached_grant_holds_the_checked_graph.pass.rs"),
        include_str!("clients_cases/cached_grant_holds_the_checked_graph.fail.rs"),
    );
}

/// A code ID cannot start an evaluation, and the first visit can publish
/// only one outcome for the program and the retained dependency graph.
#[test]
fn started_requires_a_first_visit() {
    check(
        include_str!("clients_cases/started_requires_a_first_visit.pass.rs"),
        include_str!("clients_cases/started_requires_a_first_visit.fail.rs"),
    );
    check(
        include_str!("clients_cases/started_requires_a_first_visit.pass.rs"),
        include_str!("clients_cases/started_requires_a_first_visit_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/started_requires_a_first_visit.pass.rs"),
        include_str!("clients_cases/started_requires_a_first_visit_3.fail.rs"),
    );
}

/// A scan alone cannot release or settle an evaluation. A rejected body
/// cannot start, and a released body starts at most once.
#[test]
fn running_requires_a_released_body() {
    check(
        include_str!("clients_cases/running_requires_a_released_body.pass.rs"),
        include_str!("clients_cases/running_requires_a_released_body.fail.rs"),
    );
    check(
        include_str!("clients_cases/running_requires_a_released_body.pass.rs"),
        include_str!("clients_cases/running_requires_a_released_body_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/running_requires_a_released_body.pass.rs"),
        include_str!("clients_cases/running_requires_a_released_body_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/running_requires_a_released_body.pass.rs"),
        include_str!("clients_cases/running_requires_a_released_body_4.fail.rs"),
    );
}

/// Restarting a scan cannot retain a second transition for the same body.
#[test]
fn a_pending_body_owns_the_scan() {
    check(
        include_str!("clients_cases/a_pending_body_owns_the_scan.pass.rs"),
        include_str!("clients_cases/a_pending_body_owns_the_scan.fail.rs"),
    );
    // Reverse edges cannot be transferred to a different graph or turn.
    check(
        include_str!("clients_cases/a_pending_body_owns_the_scan.pass.rs"),
        include_str!("clients_cases/a_pending_body_owns_the_scan_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_pending_body_owns_the_scan.pass.rs"),
        include_str!("clients_cases/a_pending_body_owns_the_scan_3.fail.rs"),
    );
}

/// The authorization API takes a request. It obtains the registry key
/// from the loader itself, even if that module has no dependencies.
#[test]
fn registry_keys_cannot_authorize_reuse() {
    check(
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse.pass.rs"),
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse.fail.rs"),
    );
    // The authorized cache key and static identity come from the same
    // queue head and graph. Neither can be replaced by the caller.
    check(
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse.pass.rs"),
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse.pass.rs"),
        include_str!("clients_cases/registry_keys_cannot_authorize_reuse_3.fail.rs"),
    );
}

/// A loader grant binds the key to one registry. A dynamic graph cannot
/// take an ungranted key or redirect a granted key to different sources.
#[test]
fn dynamic_graph_consumes_the_original_registry() {
    // A caller cannot relabel the heap that supplied the loader inputs.
    check(
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry.fail.rs"),
    );
    // A loader grant alone cannot bypass the module cache.
    check(
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/dynamic_graph_consumes_the_original_registry_4.fail.rs"),
    );
}

/// A cached walk cannot select a different registry entry from the
/// grant used to match the retained root.
#[test]
fn cached_walk_consumes_the_original_registry() {
    // Resolution fixes the referrer and name before the cache is inspected.
    check(
        include_str!("clients_cases/cached_walk_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/cached_walk_consumes_the_original_registry.fail.rs"),
    );
    // Cached traversal must still observe the authorizing host and meter.
    check(
        include_str!("clients_cases/cached_walk_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/cached_walk_consumes_the_original_registry_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/cached_walk_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/cached_walk_consumes_the_original_registry_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/cached_walk_consumes_the_original_registry.pass.rs"),
        include_str!("clients_cases/cached_walk_consumes_the_original_registry_4.fail.rs"),
    );
}

/// A bare identifier such as an importing script cannot decide whether
/// to skip the dependency walk for a matched module.
#[test]
fn leaf_check_uses_the_matched_record() {
    check(
        include_str!("clients_cases/leaf_check_uses_the_matched_record.pass.rs"),
        include_str!("clients_cases/leaf_check_uses_the_matched_record.fail.rs"),
    );
}

/// An independently selected cache hit cannot bypass the dependency
/// walk, or replace the outcome after its original code was checked.
#[test]
fn cached_root_keeps_the_checked_outcome() {
    check(
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome.pass.rs"),
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome.fail.rs"),
    );
    check(
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome.pass.rs"),
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome.pass.rs"),
        include_str!("clients_cases/cached_root_keeps_the_checked_outcome_3.fail.rs"),
    );
}

/// Marking a node as cached before checking its image would bypass the
/// loader and permit merged aliases. Replacing a whole node is no escape.
#[test]
fn traversal_cannot_preapprove_a_dependency() {
    // A linked node alone cannot authorize another traversal.
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.fail.rs"),
    );
    // Only the installed registry can classify this module as completed.
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_7.fail.rs"),
    );
    check(
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency.pass.rs"),
        include_str!("clients_cases/traversal_cannot_preapprove_a_dependency_8.fail.rs"),
    );
}

/// A cache hit cannot use one module's result with another's dependency graph.
#[test]
fn outcome_keeps_the_retained_code() {
    check(
        include_str!("clients_cases/outcome_keeps_the_retained_code.pass.rs"),
        include_str!("clients_cases/outcome_keeps_the_retained_code.fail.rs"),
    );
    check(
        include_str!("clients_cases/outcome_keeps_the_retained_code.pass.rs"),
        include_str!("clients_cases/outcome_keeps_the_retained_code_2.fail.rs"),
    );
}

/// Export and graph bookkeeping cannot rewrite a resolved grant.
#[test]
fn module_grants_are_not_editable_traversal_state() {
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state.pass.rs"),
        include_str!("clients_cases/module_grants_are_not_editable_traversal_state_7.fail.rs"),
    );
}

/// A pending grant owns its table borrow and can be published only once.
#[test]
fn module_grant_requires_the_pending_borrow() {
    // Only a live walk can visit a dependency when its grant is published.
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_2.fail.rs"),
    );
    // Admission receives only the unsized meter view, so its payer cannot be swapped.
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_3.fail.rs"),
    );
    // A resolver cannot refund unrelated live storage through the pending request.
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_grant_requires_the_pending_borrow.pass.rs"),
        include_str!("clients_cases/module_grant_requires_the_pending_borrow_7.fail.rs"),
    );
}

/// Visiting a module keeps the same scheduler borrowed during a nested drain.
#[test]
fn nested_jobs_borrow_the_visit() {
    check(
        include_str!("clients_cases/nested_jobs_borrow_the_visit.pass.rs"),
        include_str!("clients_cases/nested_jobs_borrow_the_visit.fail.rs"),
    );
}

#[test]
fn module_relocation_borrows_both_stores_once() {
    check(
        include_str!("clients_cases/module_relocation_borrows_both_stores_once.pass.rs"),
        include_str!("clients_cases/module_relocation_borrows_both_stores_once.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_relocation_borrows_both_stores_once.pass.rs"),
        include_str!("clients_cases/module_relocation_borrows_both_stores_once_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_relocation_borrows_both_stores_once.pass.rs"),
        include_str!("clients_cases/module_relocation_borrows_both_stores_once_3.fail.rs"),
    );
}
