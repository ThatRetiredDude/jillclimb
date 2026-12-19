//! Promise callback identity and reaction registration.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An element exposes its current identity without mutable access to it.
#[test]
fn cannot_reassign_an_issued_identity() {
    check(
        include_str!("clients_cases/cannot_reassign_an_issued_identity.pass.rs"),
        include_str!("clients_cases/cannot_reassign_an_issued_identity.fail.rs"),
    );
}

/// A missing handler always has a callback to forward the settlement to.
#[test]
fn forwarding_requires_a_result_capability() {
    check(
        include_str!("clients_cases/forwarding_requires_a_result_capability.pass.rs"),
        include_str!("clients_cases/forwarding_requires_a_result_capability.fail.rs"),
    );
}

/// Await supplies no result capability, so both settlement paths need a handler.
#[test]
fn awaiting_requires_both_handlers() {
    check(
        include_str!("clients_cases/awaiting_requires_both_handlers.pass.rs"),
        include_str!("clients_cases/awaiting_requires_both_handlers.fail.rs"),
    );
    check(
        include_str!("clients_cases/awaiting_requires_both_handlers.pass.rs"),
        include_str!("clients_cases/awaiting_requires_both_handlers_2.fail.rs"),
    );
}

/// A client cannot forge a predecessor, bypassing the append order check.
#[test]
fn predecessor_is_private() {
    check(
        include_str!("clients_cases/predecessor_is_private.pass.rs"),
        include_str!("clients_cases/predecessor_is_private.fail.rs"),
    );
}

/// Publication of a nonempty chain needs evidence of iterator exhaustion.
#[test]
fn publication_requires_consuming_an_open_head() {
    check(
        include_str!("clients_cases/publication_requires_consuming_an_open_head.pass.rs"),
        include_str!("clients_cases/publication_requires_consuming_an_open_head.fail.rs"),
    );
    check(
        include_str!("clients_cases/publication_requires_consuming_an_open_head.pass.rs"),
        include_str!("clients_cases/publication_requires_consuming_an_open_head_2.fail.rs"),
    );
}

/// Later elements cannot redirect one branch to another promise.
#[test]
fn cannot_replace_collection_callbacks() {
    check(
        include_str!("clients_cases/cannot_replace_collection_callbacks.pass.rs"),
        include_str!("clients_cases/cannot_replace_collection_callbacks.fail.rs"),
    );
}

/// A detached record cannot stand in for a live combinator transition.
#[test]
fn cannot_commit_an_observed_element() {
    check(
        include_str!("clients_cases/cannot_commit_an_observed_element.pass.rs"),
        include_str!("clients_cases/cannot_commit_an_observed_element.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_commit_an_observed_element.pass.rs"),
        include_str!("clients_cases/cannot_commit_an_observed_element_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_commit_an_observed_element.pass.rs"),
        include_str!("clients_cases/cannot_commit_an_observed_element_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_commit_an_observed_element.pass.rs"),
        include_str!("clients_cases/cannot_commit_an_observed_element_4.fail.rs"),
    );
}

/// Await authority needs the live heap. A caller cannot transfer a
/// suspended reply by replacing its issuer with a local one.
#[test]
fn suspended_reactions_require_the_issuing_heap() {
    check(
        include_str!("clients_cases/suspended_reactions_require_the_issuing_heap.pass.rs"),
        include_str!("clients_cases/suspended_reactions_require_the_issuing_heap.fail.rs"),
    );
    check(
        include_str!("clients_cases/suspended_reactions_require_the_issuing_heap.pass.rs"),
        include_str!("clients_cases/suspended_reactions_require_the_issuing_heap_2.fail.rs"),
    );
}

/// The invocation API cannot execute an observed function payload.
#[test]
fn callback_records_are_not_authority() {
    check(
        include_str!("clients_cases/callback_records_are_not_authority.pass.rs"),
        include_str!("clients_cases/callback_records_are_not_authority.fail.rs"),
    );
}

/// The heap allocates both allSettled handlers. A pair of existing slots
/// cannot replace a fresh input or append another member through a step.
#[test]
fn new_handlers_require_the_whole_input() {
    check(
        include_str!("clients_cases/new_handlers_require_the_whole_input.pass.rs"),
        include_str!("clients_cases/new_handlers_require_the_whole_input.fail.rs"),
    );
    check(
        include_str!("clients_cases/new_handlers_require_the_whole_input.pass.rs"),
        include_str!("clients_cases/new_handlers_require_the_whole_input_2.fail.rs"),
    );
}

/// Only the issuing heap can turn a parked output into a handler pair.
#[test]
fn await_output_is_not_a_pair_of_slots() {
    check(
        include_str!("clients_cases/await_output_is_not_a_pair_of_slots.pass.rs"),
        include_str!("clients_cases/await_output_is_not_a_pair_of_slots.fail.rs"),
    );
    check(
        include_str!("clients_cases/await_output_is_not_a_pair_of_slots.pass.rs"),
        include_str!("clients_cases/await_output_is_not_a_pair_of_slots_2.fail.rs"),
    );
}

/// Only the live callback selects its owner and settlement polarity.
#[test]
fn aggregate_settlement_requires_a_callback() {
    check(
        include_str!("clients_cases/aggregate_settlement_requires_a_callback.pass.rs"),
        include_str!("clients_cases/aggregate_settlement_requires_a_callback.fail.rs"),
    );
    check(
        include_str!("clients_cases/aggregate_settlement_requires_a_callback.pass.rs"),
        include_str!("clients_cases/aggregate_settlement_requires_a_callback_2.fail.rs"),
    );
}

/// A bytecode slot can name generated or adapter code. Only a resolved
/// script or module can become the source of a job.
#[test]
fn job_context_rejects_unchecked_program_slots() {
    check(
        include_str!("clients_cases/job_context_rejects_unchecked_program_slots.pass.rs"),
        include_str!("clients_cases/job_context_rejects_unchecked_program_slots.fail.rs"),
    );
}

/// Stack setup holds exactly one FIFO selection through the callback.
#[test]
fn job_selection_exclusively_borrows_its_queue_and_is_consumed() {
    check(
        include_str!(
            "clients_cases/job_selection_exclusively_borrows_its_queue_and_is_consumed.pass.rs"
        ),
        include_str!(
            "clients_cases/job_selection_exclusively_borrows_its_queue_and_is_consumed.fail.rs"
        ),
    );
    check(
        include_str!(
            "clients_cases/job_selection_exclusively_borrows_its_queue_and_is_consumed.pass.rs"
        ),
        include_str!(
            "clients_cases/job_selection_exclusively_borrows_its_queue_and_is_consumed_2.fail.rs"
        ),
    );
}
