//! The active host call owns argument-dependent operations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither a nested host nor its service can return another invocation's authority.
#[test]
fn invocation_must_match() {
    check(
        include_str!("clients_cases/nested_host_call.pass.rs"),
        include_str!("clients_cases/nested_host_call.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_native_call.pass.rs"),
        include_str!("clients_cases/nested_native_call.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_forwarded.pass.rs"),
        include_str!("clients_cases/nested_forwarded.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_pending_promise.pass.rs"),
        include_str!("clients_cases/nested_pending_promise.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_intrinsic_request.pass.rs"),
        include_str!("clients_cases/nested_intrinsic_request.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_script_evaluation.pass.rs"),
        include_str!("clients_cases/nested_script_evaluation.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_buffer_detachment.pass.rs"),
        include_str!("clients_cases/nested_buffer_detachment.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_shared_request.pass.rs"),
        include_str!("clients_cases/nested_shared_request.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_mirror_retirement.pass.rs"),
        include_str!("clients_cases/nested_mirror_retirement.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_local_alias.pass.rs"),
        include_str!("clients_cases/nested_local_alias.fail.rs"),
    );
    check(
        include_str!("clients_cases/nested_isolated_shared.pass.rs"),
        include_str!("clients_cases/nested_isolated_shared.fail.rs"),
    );
}

#[test]
fn initializer_requires_callable_binding() {
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_requires_callable_binding.fail.rs"),
    );
}

/// The unpublished function and its name cannot escape their heap or be reused.
#[test]
fn initializer_owns_its_destination() {
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_owns_its_destination.pass.rs"),
        include_str!("clients_cases/initializer_owns_its_destination_6.fail.rs"),
    );
}

/// An interrupted bootstrap cannot publish its incomplete realm.
#[test]
fn interrupted_bootstrap_consumes_batch() {
    check(
        include_str!("clients_cases/interrupted_bootstrap_consumes_batch.pass.rs"),
        include_str!("clients_cases/interrupted_bootstrap_consumes_batch.fail.rs"),
    );
}

/// A refused child realm cannot publish any earlier grants.
#[test]
fn refused_setup_consumes_batch() {
    check(
        include_str!("clients_cases/refused_setup_consumes_batch.pass.rs"),
        include_str!("clients_cases/refused_setup_consumes_batch.fail.rs"),
    );
}

/// An unpublished host request cannot be forwarded to the VM for publication.
#[test]
fn shared_attachment_is_local() {
    check(
        include_str!("clients_cases/shared_attachment_is_local.pass.rs"),
        include_str!("clients_cases/shared_attachment_is_local.fail.rs"),
    );
}

/// Argument indices have no meaning after the active call finishes.
#[test]
fn alias_resolution_is_local() {
    check(
        include_str!("clients_cases/alias_resolution_is_local.pass.rs"),
        include_str!("clients_cases/alias_resolution_is_local.fail.rs"),
    );
}

/// An alias reply can only be issued by consuming the active host call.
#[test]
fn alias_requires_a_proposal() {
    check(
        include_str!("clients_cases/alias_requires_a_proposal.pass.rs"),
        include_str!("clients_cases/alias_requires_a_proposal.fail.rs"),
    );
    check(
        include_str!("clients_cases/alias_requires_a_proposal_2.pass.rs"),
        include_str!("clients_cases/alias_requires_a_proposal_2.fail.rs"),
    );
}

/// Only the interpreter can publish a shared binding after host cleanup.
#[test]
fn request_has_no_grant() {
    check(
        include_str!("clients_cases/request_has_no_grant.pass.rs"),
        include_str!("clients_cases/request_has_no_grant.fail.rs"),
    );
}

/// Neither an unchecked host reply nor a hand-built action can enter dispatch.
#[test]
fn requires_admission() {
    check(
        include_str!("clients_cases/requires_admission.pass.rs"),
        include_str!("clients_cases/requires_admission.fail.rs"),
    );
    check(
        include_str!("clients_cases/requires_admission.pass.rs"),
        include_str!("clients_cases/requires_admission_2.fail.rs"),
    );
}

/// A host reply is consumed even if applying the operation fails.
#[test]
fn cannot_reuse_response() {
    check(
        include_str!("clients_cases/requires_admission.pass.rs"),
        include_str!("clients_cases/cannot_reuse_response.fail.rs"),
    );
}

/// Service implementations can compare identities but cannot substitute a serial.
#[test]
fn owner_is_opaque() {
    check(
        include_str!("clients_cases/owner_is_opaque.pass.rs"),
        include_str!("clients_cases/owner_is_opaque.fail.rs"),
    );
}

/// Forwarding a live dispatch cannot substitute another host or service.
#[test]
fn dispatch_owns_host_and_grant() {
    check(
        include_str!("clients_cases/dispatch_owns_host_and_grant.pass.rs"),
        include_str!("clients_cases/dispatch_owns_host_and_grant.fail.rs"),
    );
}

/// A downstream extension may inspect the grant but cannot dispatch the call again.
#[test]
fn scoped_call_cannot_reissue_dispatch() {
    check(
        include_str!("clients_cases/scoped_call_cannot_reissue_dispatch.pass.rs"),
        include_str!("clients_cases/scoped_call_cannot_reissue_dispatch.fail.rs"),
    );
}

/// Peer buffers cannot supply a selected operand, even with a longer borrow.
#[test]
fn selection_requires_dispatch() {
    check(
        include_str!("clients_cases/selection_requires_dispatch.pass.rs"),
        include_str!("clients_cases/selection_requires_dispatch.fail.rs"),
    );
    check(
        include_str!("clients_cases/selection_requires_dispatch.pass.rs"),
        include_str!("clients_cases/selection_requires_dispatch_2.fail.rs"),
    );
}

/// A host cannot replace an active call while its buffer bytes are borrowed.
#[test]
fn retains_store() {
    check(
        include_str!("clients_cases/retains_store.pass.rs"),
        include_str!("clients_cases/retains_store.fail.rs"),
    );
}

/// Raw realm-relative values cannot be returned or thrown by a host.
#[test]
fn handled_values_stay_on_the_active_call() {
    check(
        include_str!("clients_cases/handled_values_stay_on_the_active_call.pass.rs"),
        include_str!("clients_cases/handled_values_stay_on_the_active_call.fail.rs"),
    );
    check(
        include_str!("clients_cases/handled_values_stay_on_the_active_call.pass.rs"),
        include_str!("clients_cases/handled_values_stay_on_the_active_call_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/handled_values_stay_on_the_active_call.pass.rs"),
        include_str!("clients_cases/handled_values_stay_on_the_active_call_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/handled_values_stay_on_the_active_call.pass.rs"),
        include_str!("clients_cases/handled_values_stay_on_the_active_call_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/handled_values_stay_on_the_active_call.pass.rs"),
        include_str!("clients_cases/handled_values_stay_on_the_active_call_5.fail.rs"),
    );
}

/// An arbitrary object handle cannot choose a function's intrinsic realm.
#[test]
fn intrinsic_requires_a_proposal() {
    check(
        include_str!("clients_cases/intrinsic_requires_a_proposal.pass.rs"),
        include_str!("clients_cases/intrinsic_requires_a_proposal.fail.rs"),
    );
}

/// A source handle cannot be substituted for the active script argument.
#[test]
fn script_requires_a_proposal() {
    check(
        include_str!("clients_cases/script_requires_a_proposal.pass.rs"),
        include_str!("clients_cases/script_requires_a_proposal.fail.rs"),
    );
    check(
        include_str!("clients_cases/script_requires_a_proposal.pass.rs"),
        include_str!("clients_cases/script_requires_a_proposal_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/script_requires_a_proposal.pass.rs"),
        include_str!("clients_cases/script_requires_a_proposal_3.fail.rs"),
    );
}

/// Neither a saved object ID nor an invented detach key authorizes detachment.
#[test]
fn ordinary_detach_requires_direct_arguments() {
    check(
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments.pass.rs"),
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments.fail.rs"),
    );
    check(
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments.pass.rs"),
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments.pass.rs"),
        include_str!("clients_cases/ordinary_detach_requires_direct_arguments_3.fail.rs"),
    );
}

/// A mirror's detach key cannot be released by the host before core completion.
#[test]
fn mirror_key_cannot_be_released() {
    check(
        include_str!("clients_cases/mirror_key_cannot_be_released.pass.rs"),
        include_str!("clients_cases/mirror_key_cannot_be_released.fail.rs"),
    );
    check(
        include_str!("clients_cases/mirror_key_cannot_be_released.pass.rs"),
        include_str!("clients_cases/mirror_key_cannot_be_released_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/mirror_key_cannot_be_released.pass.rs"),
        include_str!("clients_cases/mirror_key_cannot_be_released_3.fail.rs"),
    );
}

/// An argument position cannot authorize a protected detach.
#[test]
fn owner_key() {
    check(
        include_str!("clients_cases/owner_key.pass.rs"),
        include_str!("clients_cases/owner_key.fail.rs"),
    );
}

/// A record can represent a callable brand but cannot carry its service.
#[test]
fn record_excludes_service() {
    check(
        include_str!("clients_cases/record_excludes_service.pass.rs"),
        include_str!("clients_cases/record_excludes_service.fail.rs"),
    );
}

/// Stale or fabricated realm indices cannot authorize reading a payload.
#[test]
fn readers_select_current_inputs() {
    check(
        include_str!("clients_cases/readers_select_current_inputs.pass.rs"),
        include_str!("clients_cases/readers_select_current_inputs.fail.rs"),
    );
    check(
        include_str!("clients_cases/readers_select_current_inputs.pass.rs"),
        include_str!("clients_cases/readers_select_current_inputs_2.fail.rs"),
    );
}

/// No argument-dependent reply can escape its dispatch. The compiler
/// rejects saving a reply even if its host and grant live forever.
#[test]
fn active_service_owns_the_reply() {
    check(
        include_str!("clients_cases/active_service_owns_the_reply.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_2.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_3.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_4.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_4.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_5.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_5.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_6.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_6.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_7.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_7.fail.rs"),
    );
    check(
        include_str!("clients_cases/active_service_owns_the_reply_8.pass.rs"),
        include_str!("clients_cases/active_service_owns_the_reply_8.fail.rs"),
    );
}

/// A service cannot retag a borrowed heap with another account.
#[test]
fn funded_heap_keeps_its_issuer() {
    check(
        include_str!("clients_cases/funded_heap_keeps_its_issuer.pass.rs"),
        include_str!("clients_cases/funded_heap_keeps_its_issuer.fail.rs"),
    );
}

/// Once committed, an import status cannot be replaced by an argument.
#[test]
fn committed_status_consumes_the_call() {
    check(
        include_str!("clients_cases/committed_status_consumes_the_call.pass.rs"),
        include_str!("clients_cases/committed_status_consumes_the_call.fail.rs"),
    );
}

/// A committed receipt consumes the call that supplied its argument.
#[test]
fn committed_argument_consumes_the_call() {
    check(
        include_str!("clients_cases/committed_argument_consumes_the_call.pass.rs"),
        include_str!("clients_cases/committed_argument_consumes_the_call.fail.rs"),
    );
}

/// A persistent root keeps its issuer even while the guest moves.
#[test]
fn root_selection_is_local() {
    check(
        include_str!("clients_cases/root_selection_is_local.pass.rs"),
        include_str!("clients_cases/root_selection_is_local.fail.rs"),
    );
    check(
        include_str!("clients_cases/root_selection_is_local.pass.rs"),
        include_str!("clients_cases/root_selection_is_local_2.fail.rs"),
    );
}

/// A callback input cannot bypass dispatch cancellation through the idle root API.
#[test]
fn retained_input_keeps_its_dispatch() {
    check(
        include_str!("clients_cases/retained_input_keeps_its_dispatch.pass.rs"),
        include_str!("clients_cases/retained_input_keeps_its_dispatch.fail.rs"),
    );
}

/// The host supplies the state, but only an admitted request can resume.
#[test]
fn submitted_state_is_not_a_continuation() {
    check(
        include_str!("clients_cases/submitted_state_is_not_a_continuation.pass.rs"),
        include_str!("clients_cases/submitted_state_is_not_a_continuation.fail.rs"),
    );
}

/// A bare slice cannot stand in for the resumed frame's slots.
#[test]
fn callback_requires_argument_slots() {
    check(
        include_str!("clients_cases/callback_requires_argument_slots.pass.rs"),
        include_str!("clients_cases/callback_requires_argument_slots.fail.rs"),
    );
}

/// A guest reply cannot choose another host function.
#[test]
fn callback_keeps_its_callee() {
    check(
        include_str!("clients_cases/callback_keeps_its_callee.pass.rs"),
        include_str!("clients_cases/callback_keeps_its_callee.fail.rs"),
    );
}

/// A public function ID cannot authorize private extension installation.
#[test]
fn initializer_requires_grant() {
    check(
        include_str!("clients_cases/initializer_requires_grant.pass.rs"),
        include_str!("clients_cases/initializer_requires_grant.fail.rs"),
    );
    check(
        include_str!("clients_cases/initializer_requires_grant.pass.rs"),
        include_str!("clients_cases/initializer_requires_grant_2.fail.rs"),
    );
}

/// Native string producers cannot turn a cell fault into an early end.
#[test]
fn utf16_requires_fallible_cells() {
    check(
        include_str!("clients_cases/utf16_requires_fallible_cells.pass.rs"),
        include_str!("clients_cases/utf16_requires_fallible_cells.fail.rs"),
    );
}

/// A retained raw slot cannot select the output of native byte conversion.
#[test]
fn private_byte_destination() {
    check(
        include_str!("clients_cases/private_byte_destination.pass.rs"),
        include_str!("clients_cases/private_byte_destination.fail.rs"),
    );
}

/// A recoverable decoding error cannot stand in for a sticky output fault.
#[test]
fn byte_decoder_and_output_failures_are_distinct() {
    check(
        include_str!("clients_cases/byte_decoder_and_output_failures_are_distinct.pass.rs"),
        include_str!("clients_cases/byte_decoder_and_output_failures_are_distinct.fail.rs"),
    );
}

/// A caller cannot append to a guest argument or reuse a finished array.
#[test]
fn fresh_array_owns_appends() {
    check(
        include_str!("clients_cases/fresh_array_owns_appends.pass.rs"),
        include_str!("clients_cases/fresh_array_owns_appends.fail.rs"),
    );
    check(
        include_str!("clients_cases/fresh_array_owns_appends.pass.rs"),
        include_str!("clients_cases/fresh_array_owns_appends_2.fail.rs"),
    );
}

/// An unfinished array cannot escape its issuing invocation across collection.
#[test]
fn fresh_array_cannot_escape() {
    check(
        include_str!("clients_cases/fresh_array_cannot_escape.pass.rs"),
        include_str!("clients_cases/fresh_array_cannot_escape.fail.rs"),
    );
}

/// Input admission cannot grant a heap's first table through a read-only loan.
#[test]
fn preflight_cannot_attach() {
    check(
        include_str!("clients_cases/preflight_cannot_attach.pass.rs"),
        include_str!("clients_cases/preflight_cannot_attach.fail.rs"),
    );
}

/// A saved number alone cannot release a claim in a live table.
#[test]
fn release_requires_issuer() {
    check(
        include_str!("clients_cases/release_requires_issuer.pass.rs"),
        include_str!("clients_cases/call_release_requires_issuer.fail.rs"),
    );
    check(
        include_str!("clients_cases/release_requires_issuer.pass.rs"),
        include_str!("clients_cases/roots_release_requires_issuer.fail.rs"),
    );
}

/// Only the issuing call can link a shared view, and it can do so only once.
#[test]
fn shared_view_keeps_its_issuer() {
    check(
        include_str!("clients_cases/nested_pending_mirror.pass.rs"),
        include_str!("clients_cases/nested_pending_mirror.fail.rs"),
    );
    check(
        include_str!("clients_cases/shared_view.pass.rs"),
        include_str!("clients_cases/shared_view_raw_slot.fail.rs"),
    );
    check(
        include_str!("clients_cases/shared_view.pass.rs"),
        include_str!("clients_cases/shared_view_reuse.fail.rs"),
    );
}

/// One request owns both claims. Either persist the pair or abandon it.
#[test]
fn pending_promise_owns_reply() {
    check(
        include_str!("clients_cases/pending_promise_owns_reply.pass.rs"),
        include_str!("clients_cases/promise_consumes_call.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_promise_owns_reply.pass.rs"),
        include_str!("clients_cases/promise_hides_resolver.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_promise_owns_reply.pass.rs"),
        include_str!("clients_cases/promise_consumes_claims.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_promise_owns_reply.pass.rs"),
        include_str!("clients_cases/promise_keys_stay_paired.fail.rs"),
    );
}

/// One live claim cannot supply both sides of a transfer.
#[test]
fn transfer_requires_two_owners() {
    check(
        include_str!("clients_cases/transfer_requires_two_owners.pass.rs"),
        include_str!("clients_cases/transfer_requires_two_owners.fail.rs"),
    );
}

/// A callback cannot replace or reuse its payer while publication is pending.
#[test]
fn delivery_keeps_the_meter() {
    check(
        include_str!("clients_cases/delivery_keeps_the_meter.pass.rs"),
        include_str!("clients_cases/delivery_keeps_the_meter.fail.rs"),
    );
}

/// Neither a JSON operand nor its callback state may be a raw heap handle.
#[test]
fn builtin_selects_both_operands() {
    check(
        include_str!("clients_cases/call_builtin.pass.rs"),
        include_str!("clients_cases/call_builtin_value.fail.rs"),
    );
    check(
        include_str!("clients_cases/call_builtin.pass.rs"),
        include_str!("clients_cases/call_builtin_state.fail.rs"),
    );
}

/// A second selection cannot change the action behind an outstanding JSON reply.
#[test]
fn builtin_consumes_the_request() {
    check(
        include_str!("clients_cases/builtin_consumes_the_request.pass.rs"),
        include_str!("clients_cases/builtin_consumes_the_request.fail.rs"),
    );
}
