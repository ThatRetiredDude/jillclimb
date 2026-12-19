//! Host callbacks preserve the distinction between a tag and a thrown exception.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only paired retirement can defer a validated change of depth.
#[test]
fn prepared_depth_stays_in_retirement() {
    check(
        include_str!("clients_cases/prepared_depth_stays_in_retirement.pass.rs"),
        include_str!("clients_cases/prepared_depth_stays_in_retirement.fail.rs"),
    );
}

/// Reserving an entry or reply pins the operands and the paying task together.
#[test]
fn parked_room_owns_stack_and_payer() {
    check(
        include_str!("clients_cases/parked_room_owns_stack_and_payer.pass.rs"),
        include_str!("clients_cases/parked_room_owns_stack_and_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/parked_room_owns_stack_and_payer.pass.rs"),
        include_str!("clients_cases/parked_room_owns_stack_and_payer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/parked_room_owns_stack_and_payer_3.pass.rs"),
        include_str!("clients_cases/parked_room_owns_stack_and_payer_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/parked_room_owns_stack_and_payer_3.pass.rs"),
        include_str!("clients_cases/parked_room_owns_stack_and_payer_4.fail.rs"),
    );
}

/// Private controls cannot be paired with those of another payer.
#[test]
fn paired_controls_stay_in_their_stack() {
    check(
        include_str!("clients_cases/paired_controls_stay_in_their_stack.pass.rs"),
        include_str!("clients_cases/paired_controls_stay_in_their_stack.fail.rs"),
    );
    check(
        include_str!("clients_cases/paired_controls_stay_in_their_stack.pass.rs"),
        include_str!("clients_cases/paired_controls_stay_in_their_stack_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/paired_controls_stay_in_their_stack.pass.rs"),
        include_str!("clients_cases/paired_controls_stay_in_their_stack_3.fail.rs"),
    );
}

/// External label retirement cannot bypass its issuer or inject a paired cut.
#[test]
fn pending_label_retirement() {
    check(
        include_str!("clients_cases/pending_label_retirement.pass.rs"),
        include_str!("clients_cases/pending_label_retirement.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_label_retirement.pass.rs"),
        include_str!("clients_cases/pending_label_retirement_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/pending_label_retirement.pass.rs"),
        include_str!("clients_cases/pending_label_retirement_3.fail.rs"),
    );
}

/// A callback cannot throw the exception's tag in place of its identity.
#[test]
fn throw_requires_exception() {
    check(
        include_str!("clients_cases/throw_requires_exception.pass.rs"),
        include_str!("clients_cases/throw_requires_exception.fail.rs"),
    );
    check(
        include_str!("clients_cases/throw_requires_exception.pass.rs"),
        include_str!("clients_cases/throw_requires_exception_2.fail.rs"),
    );
}

/// An arbitrary external cannot be used to allocate an exception.
#[test]
fn creation_requires_tag() {
    check(
        include_str!("clients_cases/creation_requires_tag.pass.rs"),
        include_str!("clients_cases/creation_requires_tag.fail.rs"),
    );
}

/// An external and a raw function address both lack the issuing store.
#[test]
fn invoke_requires_a_call_entry() {
    check(
        include_str!("clients_cases/invoke_requires_a_call_entry.pass.rs"),
        include_str!("clients_cases/invoke_requires_a_call_entry.fail.rs"),
    );
    check(
        include_str!("clients_cases/invoke_requires_a_call_entry.pass.rs"),
        include_str!("clients_cases/invoke_requires_a_call_entry_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/invoke_requires_a_call_entry.pass.rs"),
        include_str!("clients_cases/invoke_requires_a_call_entry_3.fail.rs"),
    );
}

/// A function and a tag can share a signature but only a tag constructs an exception.
#[test]
fn exception_requires_a_tag() {
    check(
        include_str!("clients_cases/exception_requires_a_tag.pass.rs"),
        include_str!("clients_cases/exception_requires_a_tag.fail.rs"),
    );
}

/// A table address cannot select a linear memory, even at the same numeric index.
#[test]
fn memory_requires_a_memory_entry() {
    check(
        include_str!("clients_cases/memory_requires_a_memory_entry.pass.rs"),
        include_str!("clients_cases/memory_requires_a_memory_entry.fail.rs"),
    );
}

/// A consumed legacy catch cannot be installed a second time.
#[test]
fn install_catch_once() {
    check(
        include_str!("clients_cases/install_catch_once.pass.rs"),
        include_str!("clients_cases/install_catch_once.fail.rs"),
    );
}

/// An all-ones stack value cannot stand in for a host growth outcome.
#[test]
fn host_growth_outcome() {
    check(
        include_str!("clients_cases/host_growth_outcome.pass.rs"),
        include_str!("clients_cases/host_growth_outcome.fail.rs"),
    );
}

/// Opening a block cannot bypass payment or pair unrelated labels and code.
#[test]
fn no_unchecked_opener() {
    check(
        include_str!("clients_cases/no_unchecked_opener.pass.rs"),
        include_str!("clients_cases/no_unchecked_opener.fail.rs"),
    );
}

/// Dispatch cannot substitute unpaid metadata for the instruction it advanced past.
#[test]
fn no_instruction_substitution() {
    check(
        include_str!("clients_cases/no_instruction_substitution.pass.rs"),
        include_str!("clients_cases/no_instruction_substitution.fail.rs"),
    );
}

/// A catch keeps its original stack borrowed until delegation or entry.
#[test]
fn catch_retains_the_unwinding_stack() {
    check(
        include_str!("clients_cases/catch_retains_the_unwinding_stack.pass.rs"),
        include_str!("clients_cases/catch_retains_the_unwinding_stack.fail.rs"),
    );
    check(
        include_str!("clients_cases/catch_retains_the_unwinding_stack.pass.rs"),
        include_str!("clients_cases/catch_retains_the_unwinding_stack_2.fail.rs"),
    );
}

/// A caller cannot redirect a catch to another stack.
#[test]
fn no_catch_substitution() {
    check(
        include_str!("clients_cases/no_catch_substitution.pass.rs"),
        include_str!("clients_cases/no_catch_substitution.fail.rs"),
    );
}

/// Neither half of the control stack can be replaced independently.
#[test]
fn control_storage_is_private() {
    check(
        include_str!("clients_cases/control_storage_is_private.pass.rs"),
        include_str!("clients_cases/control_storage_is_private.fail.rs"),
    );
    check(
        include_str!("clients_cases/control_storage_is_private.pass.rs"),
        include_str!("clients_cases/control_storage_is_private_2.fail.rs"),
    );
}

/// A depth or host key cannot stand in for a particular suspension.
#[test]
fn reply_requires_selection() {
    check(
        include_str!("clients_cases/reply_requires_selection.pass.rs"),
        include_str!("clients_cases/reply_requires_selection.fail.rs"),
    );
    check(
        include_str!("clients_cases/reply_requires_selection.pass.rs"),
        include_str!("clients_cases/reply_requires_selection_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/reply_requires_selection.pass.rs"),
        include_str!("clients_cases/reply_requires_selection_3.fail.rs"),
    );
}

/// A saved depth cannot cancel a callback that reused the same slot.
#[test]
fn cancellation_requires_selection() {
    check(
        include_str!("clients_cases/cancellation_requires_selection.pass.rs"),
        include_str!("clients_cases/cancellation_requires_selection.fail.rs"),
    );
    check(
        include_str!("clients_cases/cancellation_requires_selection.pass.rs"),
        include_str!("clients_cases/cancellation_requires_selection_2.fail.rs"),
    );
}

/// A checked reply cannot outlive the entry or pop another suspension.
#[test]
fn reply_locks_the_entry() {
    check(
        include_str!("clients_cases/reply_locks_the_entry.pass.rs"),
        include_str!("clients_cases/reply_locks_the_entry.fail.rs"),
    );
    check(
        include_str!("clients_cases/reply_locks_the_entry.pass.rs"),
        include_str!("clients_cases/reply_locks_the_entry_2.fail.rs"),
    );
}

/// An import cannot report success without submitting its own results.
#[test]
fn direct_reply_requires_results() {
    check(
        include_str!("clients_cases/direct_reply_requires_results.pass.rs"),
        include_str!("clients_cases/direct_reply_requires_results.fail.rs"),
    );
    check(
        include_str!("clients_cases/direct_reply_requires_results.pass.rs"),
        include_str!("clients_cases/direct_reply_requires_results_2.fail.rs"),
    );
}

/// An unresolved host key cannot be returned in place of a store address.
#[test]
fn host_key_is_not_an_export() {
    check(
        include_str!("clients_cases/host_key_is_not_an_export.pass.rs"),
        include_str!("clients_cases/host_key_is_not_an_export.fail.rs"),
    );
    check(
        include_str!("clients_cases/host_key_is_not_an_export.pass.rs"),
        include_str!("clients_cases/host_key_is_not_an_export_2.fail.rs"),
    );
}

/// A suspended start has already linked. Its callback cannot reject the link.
#[test]
fn callback_cannot_return_a_core_error() {
    check(
        include_str!("clients_cases/callback_cannot_return_a_core_error.pass.rs"),
        include_str!("clients_cases/callback_cannot_return_a_core_error.fail.rs"),
    );
}

/// Snapshot bindings require one checked view of image and catalog identity.
#[test]
fn source_hints_are_paired() {
    check(
        include_str!("clients_cases/source_hints_are_paired.pass.rs"),
        include_str!("clients_cases/source_hints_are_paired.fail.rs"),
    );
    check(
        include_str!("clients_cases/source_hints_are_paired.pass.rs"),
        include_str!("clients_cases/source_hints_are_paired_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/source_hints_are_paired.pass.rs"),
        include_str!("clients_cases/source_hints_are_paired_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/source_hints_are_paired_4.pass.rs"),
        include_str!("clients_cases/source_hints_are_paired_4.fail.rs"),
    );
}

/// A guest or snapshot index carries no issuing store.
#[test]
fn callback_requires_a_store_exception() {
    check(
        include_str!("clients_cases/callback_requires_a_store_exception.pass.rs"),
        include_str!("clients_cases/callback_requires_a_store_exception.fail.rs"),
    );
}

/// Possession of a raw tag address does not establish which store issued it.
#[test]
fn creation_rejects_raw_tag() {
    check(
        include_str!("clients_cases/creation_rejects_raw_tag.pass.rs"),
        include_str!("clients_cases/creation_rejects_raw_tag.fail.rs"),
    );
}

/// Local addresses cannot grant access to mutable globals and tables.
#[test]
fn data_writes_require_entries() {
    check(
        include_str!("clients_cases/data_writes_require_entries.pass.rs"),
        include_str!("clients_cases/data_writes_require_entries.fail.rs"),
    );
    check(
        include_str!("clients_cases/data_writes_require_entries.pass.rs"),
        include_str!("clients_cases/data_writes_require_entries_2.fail.rs"),
    );
}

/// Snapshot addresses contain no live store authority, even if their
/// numeric index and signature match a private function in another store.
#[test]
fn guest_indices_are_not_host_arguments() {
    check(
        include_str!("clients_cases/guest_indices_are_not_host_arguments.pass.rs"),
        include_str!("clients_cases/guest_indices_are_not_host_arguments.fail.rs"),
    );
    check(
        include_str!("clients_cases/guest_indices_are_not_host_arguments.pass.rs"),
        include_str!("clients_cases/guest_indices_are_not_host_arguments_2.fail.rs"),
    );
}

/// Neither callback path can fabricate a local result from a codec record.
#[test]
fn callback_results_need_origin() {
    check(
        include_str!("clients_cases/callback_results_need_origin.pass.rs"),
        include_str!("clients_cases/callback_results_need_origin.fail.rs"),
    );
    check(
        include_str!("clients_cases/callback_results_need_origin_2.pass.rs"),
        include_str!("clients_cases/callback_results_need_origin_2.fail.rs"),
    );
}

/// A raw aggregate ID must not enter the store through extern conversion.
#[test]
fn aggregate_addresses_are_not_host_handles() {
    check(
        include_str!("clients_cases/aggregate_addresses_are_not_host_handles.pass.rs"),
        include_str!("clients_cases/aggregate_addresses_are_not_host_handles.fail.rs"),
    );
}

/// A preflight conversion needs the actual export or pending reply, not
/// just an index that can select a different store or a later call.
#[test]
fn conversion_requires_a_destination() {
    check(
        include_str!("clients_cases/conversion_requires_a_destination.pass.rs"),
        include_str!("clients_cases/conversion_requires_a_destination.fail.rs"),
    );
    check(
        include_str!("clients_cases/conversion_requires_a_destination.pass.rs"),
        include_str!("clients_cases/conversion_requires_a_destination_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/conversion_requires_a_destination.pass.rs"),
        include_str!("clients_cases/conversion_requires_a_destination_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/conversion_requires_a_destination.pass.rs"),
        include_str!("clients_cases/conversion_requires_a_destination_4.fail.rs"),
    );
}

/// A wake cannot be read from a retired notification or retargeted to another call.
#[test]
fn wake_requires_the_current_suspension() {
    check(
        include_str!("clients_cases/wake_requires_the_current_suspension.pass.rs"),
        include_str!("clients_cases/wake_requires_the_current_suspension.fail.rs"),
    );
    check(
        include_str!("clients_cases/wake_requires_the_current_suspension.pass.rs"),
        include_str!("clients_cases/wake_requires_the_current_suspension_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/wake_requires_the_current_suspension.pass.rs"),
        include_str!("clients_cases/wake_requires_the_current_suspension_3.fail.rs"),
    );
}

/// The argument view and import identity must come from the same call.
#[test]
fn arguments_require_a_callback() {
    check(
        include_str!("clients_cases/arguments_require_a_callback.pass.rs"),
        include_str!("clients_cases/arguments_require_a_callback.fail.rs"),
    );
    check(
        include_str!("clients_cases/arguments_require_a_callback.pass.rs"),
        include_str!("clients_cases/arguments_require_a_callback_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/arguments_require_a_callback.pass.rs"),
        include_str!("clients_cases/arguments_require_a_callback_3.fail.rs"),
    );
}

/// Editing operands cannot detach their reservation from the control stack.
#[test]
fn operand_allocation_stays_with_controls() {
    check(
        include_str!("clients_cases/operand_allocation_stays_with_controls.pass.rs"),
        include_str!("clients_cases/operand_allocation_stays_with_controls.fail.rs"),
    );
    check(
        include_str!("clients_cases/operand_allocation_stays_with_controls.pass.rs"),
        include_str!("clients_cases/operand_allocation_stays_with_controls_2.fail.rs"),
    );
}

/// Raw offsets do not carry the store that defines their type indices.
#[test]
fn metadata_uses_entries() {
    check(
        include_str!("clients_cases/metadata_uses_entries.pass.rs"),
        include_str!("clients_cases/metadata_uses_entries.fail.rs"),
    );
    check(
        include_str!("clients_cases/metadata_uses_entries.pass.rs"),
        include_str!("clients_cases/metadata_uses_entries_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/metadata_uses_entries.pass.rs"),
        include_str!("clients_cases/metadata_uses_entries_3.fail.rs"),
    );
}

/// An import receipt permits reflection, never another invocation.
#[test]
fn reflection_is_not_callable() {
    check(
        include_str!("clients_cases/reflection_is_not_callable.pass.rs"),
        include_str!("clients_cases/reflection_is_not_callable.fail.rs"),
    );
}

/// Reading the current activation requires the paying task.
#[test]
fn activation_requires_task() {
    check(
        include_str!("clients_cases/activation_requires_task.pass.rs"),
        include_str!("clients_cases/activation_requires_task.fail.rs"),
    );
}

/// Only dispatch can pair a closing block with its decoded fallthrough PC.
#[test]
fn private_end() {
    check(
        include_str!("clients_cases/private_end.pass.rs"),
        include_str!("clients_cases/private_end.fail.rs"),
    );
}

/// A stack only lends its operands through a view. Foreign controls cannot
/// be substituted for either half of its callback retirement.
#[test]
fn operand_view_cannot_choose_reply_controls() {
    check(
        include_str!("clients_cases/operand_view_cannot_choose_reply_controls.pass.rs"),
        include_str!("clients_cases/operand_view_cannot_choose_reply_controls.fail.rs"),
    );
}
