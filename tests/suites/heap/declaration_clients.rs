//! External clients publishing related heap changes.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A string producer cannot replace the payer before publication.
#[test]
fn rendering_keeps_the_heap_payer() {
    check(
        include_str!("declaration_clients_cases/rendering_keeps_the_heap_payer.pass.rs"),
        include_str!("declaration_clients_cases/rendering_keeps_the_heap_payer.fail.rs"),
    );
}

/// A resumed lazy frame cannot publish a copied heap record as its yield.
#[test]
fn lazy_yields_cannot_replace_captures() {
    check(
        include_str!("declaration_clients_cases/lazy_yields_cannot_replace_captures.pass.rs"),
        include_str!("declaration_clients_cases/lazy_yields_cannot_replace_captures.fail.rs"),
    );
}

/// A root can only mint a symbol. Registry and foreign heap IDs never
/// enter the installation operation.
#[test]
fn well_known_symbols_cannot_be_imported() {
    check(
        include_str!("declaration_clients_cases/well_known_symbols_cannot_be_imported.pass.rs"),
        include_str!("declaration_clients_cases/well_known_symbols_cannot_be_imported.fail.rs"),
    );
}

/// Boxing cannot smuggle a copied object brand through primitive conversion.
#[test]
fn wrapper_requires_a_primitive() {
    check(
        include_str!("declaration_clients_cases/wrapper_requires_a_primitive.pass.rs"),
        include_str!("declaration_clients_cases/wrapper_requires_a_primitive.fail.rs"),
    );
}

/// Committing a saved global object cannot undo an intervening change to
/// its extensibility or restore private links into a replacement heap.
#[test]
fn exclusive_global() {
    check(
        include_str!("declaration_clients_cases/exclusive_global.pass.rs"),
        include_str!("declaration_clients_cases/exclusive_global.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/exclusive_global.pass.rs"),
        include_str!("declaration_clients_cases/exclusive_global_2.fail.rs"),
    );
}

/// An arbitrary frozen array cannot enter the template cache.
#[test]
fn template_pair_is_required() {
    check(
        include_str!("declaration_clients_cases/template_pair_is_required.pass.rs"),
        include_str!("declaration_clients_cases/template_pair_is_required.fail.rs"),
    );
}

/// Swapping through a general batch could rewind a different heap, erasing
/// committed objects and reissuing their identifiers.
#[test]
fn transaction_heap_cannot_move() {
    check(
        include_str!("declaration_clients_cases/transaction_heap_cannot_move.pass.rs"),
        include_str!("declaration_clients_cases/transaction_heap_cannot_move.fail.rs"),
    );
}

/// Detached call heads cannot be retargeted to a different heap or slot.
#[test]
fn argument_heads_cannot_be_retargeted() {
    check(
        include_str!("declaration_clients_cases/argument_heads_cannot_be_retargeted.pass.rs"),
        include_str!("declaration_clients_cases/argument_heads_cannot_be_retargeted.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/argument_heads_cannot_be_retargeted.pass.rs"),
        include_str!("declaration_clients_cases/argument_heads_cannot_be_retargeted_2.fail.rs"),
    );
}

/// A live iterator transition cannot replace the helper's capture extent.
#[test]
fn fixed_joint_captures() {
    check(
        include_str!("declaration_clients_cases/fixed_joint_captures.pass.rs"),
        include_str!("declaration_clients_cases/fixed_joint_captures.fail.rs"),
    );
}

/// A revocable pair cannot start with cleared slots or an independently
/// selected target for the revoker.
#[test]
fn complete_revocable_pair() {
    check(
        include_str!("declaration_clients_cases/complete_revocable_pair.pass.rs"),
        include_str!("declaration_clients_cases/complete_revocable_pair.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/complete_revocable_pair.pass.rs"),
        include_str!("declaration_clients_cases/complete_revocable_pair_2.fail.rs"),
    );
}

/// An observed binding exposes no authority to insert its header
/// independently of the receiver, argument count and constructor target.
#[test]
fn complete_bound_function() {
    check(
        include_str!("declaration_clients_cases/complete_bound_function.pass.rs"),
        include_str!("declaration_clients_cases/complete_bound_function.fail.rs"),
    );
}

/// An observed namespace identifies its module but never exposes a
/// transferable head into the owner's private export list.
#[test]
fn namespace_has_no_transferable_exports() {
    check(
        include_str!("declaration_clients_cases/namespace_has_no_transferable_exports.pass.rs"),
        include_str!("declaration_clients_cases/namespace_has_no_transferable_exports.fail.rs"),
    );
}

/// A lexical write cannot switch heaps or reuse its observed TDZ state.
#[test]
fn exclusive_export() {
    check(
        include_str!("declaration_clients_cases/exclusive_export.pass.rs"),
        include_str!("declaration_clients_cases/exclusive_export.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/exclusive_export.pass.rs"),
        include_str!("declaration_clients_cases/exclusive_export_2.fail.rs"),
    );
}

/// Only a fresh, single-use publication can create an `ArrayBuffer` owner.
#[test]
fn buffer_owner_requires_publication() {
    check(
        include_str!("declaration_clients_cases/buffer_owner_requires_publication.pass.rs"),
        include_str!("declaration_clients_cases/buffer_owner_requires_publication.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/buffer_owner_requires_publication.pass.rs"),
        include_str!("declaration_clients_cases/buffer_owner_requires_publication_2.fail.rs"),
    );
}

/// A cache edit can publish only once and cannot accept a substitute owner.
#[test]
fn formatter_publication() {
    check(
        include_str!("declaration_clients_cases/formatter_publication.pass.rs"),
        include_str!("declaration_clients_cases/formatter_publication.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/formatter_publication.pass.rs"),
        include_str!("declaration_clients_cases/formatter_publication_2.fail.rs"),
    );
}

/// A copied header cannot stand in for a fresh capture. The heap selects
/// the intrinsic prototype and never accepts an independent destination.
#[test]
fn iterator_capture() {
    check(
        include_str!("declaration_clients_cases/iterator_capture.pass.rs"),
        include_str!("declaration_clients_cases/iterator_capture.fail.rs"),
    );
}

/// The heap alone computes a boundary and the transition can only be used once.
#[test]
fn segment_transition() {
    check(
        include_str!("declaration_clients_cases/segment_transition.pass.rs"),
        include_str!("declaration_clients_cases/segment_transition.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/segment_transition_2.pass.rs"),
        include_str!("declaration_clients_cases/segment_transition_2.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/segment_transition_2.pass.rs"),
        include_str!("declaration_clients_cases/segment_transition_3.fail.rs"),
    );
}

/// Live parameter cells must stay contiguous and share one owner and scope.
#[test]
fn parameter_group() {
    check(
        include_str!("declaration_clients_cases/parameter_group.pass.rs"),
        include_str!("declaration_clients_cases/parameter_group.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/parameter_group.pass.rs"),
        include_str!("declaration_clients_cases/parameter_group_2.fail.rs"),
    );
}

/// Retiring an await consumes the pair, not two interchangeable callbacks.
#[test]
fn await_retirement_owns_both_handlers() {
    check(
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers.pass.rs"),
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers.pass.rs"),
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers_2.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers.pass.rs"),
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers_3.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers.pass.rs"),
        include_str!("declaration_clients_cases/await_retirement_owns_both_handlers_4.fail.rs"),
    );
}

/// Only the issuing heap chooses an offset. Publishing consumes the transition.
#[test]
fn string_transition() {
    check(
        include_str!("declaration_clients_cases/string_transition.pass.rs"),
        include_str!("declaration_clients_cases/string_transition.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/string_transition.pass.rs"),
        include_str!("declaration_clients_cases/string_transition_2.fail.rs"),
    );
}

/// A prepared step cannot swap its source or be published twice.
#[test]
fn array_step() {
    check(
        include_str!("declaration_clients_cases/array_step.pass.rs"),
        include_str!("declaration_clients_cases/array_step.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/array_step.pass.rs"),
        include_str!("declaration_clients_cases/array_step_2.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/array_step.pass.rs"),
        include_str!("declaration_clients_cases/array_step_3.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/array_step.pass.rs"),
        include_str!("declaration_clients_cases/array_step_4.fail.rs"),
    );
}

/// History initialization can no longer be separated from constructor publication.
#[test]
fn original_regexp() {
    check(
        include_str!("declaration_clients_cases/original_regexp.pass.rs"),
        include_str!("declaration_clients_cases/original_regexp.fail.rs"),
    );
}

/// Publishing an Intl root cannot substitute a caller's symbol, even when
/// it has the same description as the realm's legacy fallback.
#[test]
fn intl_installer() {
    check(
        include_str!("declaration_clients_cases/intl_installer.pass.rs"),
        include_str!("declaration_clients_cases/intl_installer.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/intl_installer.pass.rs"),
        include_str!("declaration_clients_cases/intl_installer_2.fail.rs"),
    );
}

/// An unfinished arguments object has no publication or rebranding capability.
#[test]
fn arguments_require_attributes() {
    check(
        include_str!("declaration_clients_cases/arguments_require_attributes.pass.rs"),
        include_str!("declaration_clients_cases/arguments_require_attributes.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/arguments_require_attributes.pass.rs"),
        include_str!("declaration_clients_cases/arguments_require_attributes_2.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/arguments_require_attributes.pass.rs"),
        include_str!("declaration_clients_cases/arguments_require_attributes_3.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/arguments_require_attributes.pass.rs"),
        include_str!("declaration_clients_cases/arguments_require_attributes_4.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/arguments_require_attributes.pass.rs"),
        include_str!("declaration_clients_cases/arguments_require_attributes_5.fail.rs"),
    );
}

/// A full window takes new guest values instead of replacement slot data.
#[test]
fn buffered_step_cannot_install_history() {
    check(
        include_str!("declaration_clients_cases/buffered_step_cannot_install_history.pass.rs"),
        include_str!("declaration_clients_cases/buffered_step_cannot_install_history.fail.rs"),
    );
}

/// Only fresh modes can create a helper. A live kind can include history.
#[test]
fn buffered_mode_has_no_retained_history() {
    check(
        include_str!("declaration_clients_cases/buffered_mode_has_no_retained_history.pass.rs"),
        include_str!("declaration_clients_cases/buffered_mode_has_no_retained_history.fail.rs"),
    );
}

/// Live creation accepts captures without the historical completion bit.
#[test]
fn initial_regexp_iteration() {
    check(
        include_str!("declaration_clients_cases/initial_regexp_iteration.pass.rs"),
        include_str!("declaration_clients_cases/initial_regexp_iteration.fail.rs"),
    );
}

/// Bootstrap derives the destination from the builtin and active realm.
#[test]
fn original_function_destination() {
    check(
        include_str!("declaration_clients_cases/original_function_destination.pass.rs"),
        include_str!("declaration_clients_cases/original_function_destination.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/original_function_destination.pass.rs"),
        include_str!("declaration_clients_cases/original_function_destination_2.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/original_function_destination.pass.rs"),
        include_str!("declaration_clients_cases/original_function_destination_3.fail.rs"),
    );
}

/// Recompilation derives the permanent property from the same matcher.
/// A separate property destination and copied brand cannot be supplied.
#[test]
fn recompile_has_one_destination() {
    check(
        include_str!("declaration_clients_cases/recompile_has_one_destination.pass.rs"),
        include_str!("declaration_clients_cases/recompile_has_one_destination.fail.rs"),
    );
}

/// Neither an observed id nor a different heap can redirect a checked spelling.
#[test]
fn raw_json_spelling() {
    check(
        include_str!("declaration_clients_cases/raw_json_spelling.pass.rs"),
        include_str!("declaration_clients_cases/raw_json_spelling.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/raw_json_spelling.pass.rs"),
        include_str!("declaration_clients_cases/raw_json_spelling_2.fail.rs"),
    );
    // A retained slot cannot authorize unparsed bytes from a second host view.
    check(
        include_str!("declaration_clients_cases/raw_json_spelling_3.pass.rs"),
        include_str!("declaration_clients_cases/raw_json_spelling_3.fail.rs"),
    );
}

/// Class creation cannot take a second, unrelated prototype id.
#[test]
fn class_home_is_derived() {
    check(
        include_str!("declaration_clients_cases/class_home_is_derived.pass.rs"),
        include_str!("declaration_clients_cases/class_home_is_derived.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/class_home_is_derived.pass.rs"),
        include_str!("declaration_clients_cases/class_home_is_derived_2.fail.rs"),
    );
}

/// A client cannot retain an infallible slot write after cancellation.
#[test]
fn checked_slot_publication() {
    check(
        include_str!("declaration_clients_cases/checked_slot_publication.pass.rs"),
        include_str!("declaration_clients_cases/checked_slot_publication.fail.rs"),
    );
}

/// Slot initialization cannot bypass the payer through an unmetered setter.
#[test]
fn slot_changes_need_the_payer() {
    check(
        include_str!("declaration_clients_cases/slot_changes_need_the_payer.pass.rs"),
        include_str!("declaration_clients_cases/slot_changes_need_the_payer.fail.rs"),
    );
}

/// A cursor on provisional keys cannot follow recycled slots after rollback.
#[test]
fn batch_keys_cannot_resume_after_rollback() {
    check(
        include_str!("declaration_clients_cases/batch_keys_cannot_resume_after_rollback.pass.rs"),
        include_str!("declaration_clients_cases/batch_keys_cannot_resume_after_rollback.fail.rs"),
    );
}

/// An abandoned bound-function lookup cannot share incomplete marks
/// or release its scratch debit while the traversal is still live.
#[test]
fn instance_lookup_owns_the_traversal() {
    check(
        include_str!("declaration_clients_cases/instance_lookup_owns_the_traversal.pass.rs"),
        include_str!("declaration_clients_cases/instance_lookup_owns_the_traversal.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/instance_lookup_owns_the_traversal.pass.rs"),
        include_str!("declaration_clients_cases/instance_lookup_owns_the_traversal_2.fail.rs"),
    );
}

/// A suspended concat iterator has already yielded through a captured method.
#[test]
fn active_concat_requires_a_method() {
    check(
        include_str!("declaration_clients_cases/active_concat_requires_a_method.pass.rs"),
        include_str!("declaration_clients_cases/active_concat_requires_a_method.fail.rs"),
    );
}

/// A live proxy starts with both links and no ordinary parent.
#[test]
fn proxy_links_are_required() {
    check(
        include_str!("declaration_clients_cases/proxy_links_are_required.pass.rs"),
        include_str!("declaration_clients_cases/proxy_links_are_required.fail.rs"),
    );
}

/// An external disposal client cannot substitute an index or exchange
/// two writable promise records.
#[test]
fn disposal_requires_a_key_and_does_not_lend_records() {
    check(
        include_str!(
            "declaration_clients_cases/disposal_requires_a_key_and_does_not_lend_records.pass.rs"
        ),
        include_str!(
            "declaration_clients_cases/disposal_requires_a_key_and_does_not_lend_records.fail.rs"
        ),
    );
    check(
        include_str!(
            "declaration_clients_cases/disposal_requires_a_key_and_does_not_lend_records.pass.rs"
        ),
        include_str!(
            "declaration_clients_cases/disposal_requires_a_key_and_does_not_lend_records_2.fail.rs"
        ),
    );
}

/// No public writer accepts an untraced heap. While tracing, even its
/// owner must wait until the consuming relocation or abandon the trace.
#[test]
fn relocation_consumes_the_only_traced_heap() {
    check(
        include_str!("declaration_clients_cases/relocation_consumes_the_only_traced_heap.pass.rs"),
        include_str!("declaration_clients_cases/relocation_consumes_the_only_traced_heap.fail.rs"),
    );
    check(
        include_str!("declaration_clients_cases/relocation_consumes_the_only_traced_heap.pass.rs"),
        include_str!(
            "declaration_clients_cases/relocation_consumes_the_only_traced_heap_2.fail.rs"
        ),
    );
    check(
        include_str!("declaration_clients_cases/relocation_consumes_the_only_traced_heap.pass.rs"),
        include_str!(
            "declaration_clients_cases/relocation_consumes_the_only_traced_heap_3.fail.rs"
        ),
    );
}

/// Only a completed restore can authorize keys. A resolver cannot read a
/// provisional service from the heap before the entire batch commits.
#[test]
fn restored_keys_require_exclusive_publication() {
    // The permission query cannot capture a neighboring host.
    check(
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication.pass.rs"
        ),
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication.fail.rs"
        ),
    );
    check(
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication.pass.rs"
        ),
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication_2.fail.rs"
        ),
    );
    check(
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication.pass.rs"
        ),
        include_str!(
            "declaration_clients_cases/restored_keys_require_exclusive_publication_3.fail.rs"
        ),
    );
}

/// A guest observation cannot disclose the live heap issuer.
#[test]
fn host_origin_is_private() {
    check(
        include_str!("declaration_clients_cases/host_origin_is_private.pass.rs"),
        include_str!("declaration_clients_cases/host_origin_is_private.fail.rs"),
    );
}
