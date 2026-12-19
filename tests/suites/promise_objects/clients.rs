//! Ownership and construction of native promise handlers.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only the fulfillment handler may own the parked frame's output.
#[test]
fn rejection_cannot_claim_the_output() {
    check(
        include_str!("clients_cases/rejection_cannot_claim_the_output.pass.rs"),
        include_str!("clients_cases/rejection_cannot_claim_the_output.fail.rs"),
    );
}

/// An individual reaction cannot be an arbitrary heap brand.
#[test]
fn ordinary_objects_are_not_reactions() {
    check(
        include_str!("clients_cases/ordinary_objects_are_not_reactions.pass.rs"),
        include_str!("clients_cases/ordinary_objects_are_not_reactions.fail.rs"),
    );
}

/// An observation of an old executor cannot authorize its next capture.
#[test]
fn executor_capture_requires_arguments() {
    check(
        include_str!("clients_cases/executor_capture_requires_arguments.pass.rs"),
        include_str!("clients_cases/executor_capture_requires_arguments.fail.rs"),
    );
}

/// Only the destination slot can supply the self-reference.
#[test]
fn executor_allocation_cannot_supply_an_owner() {
    check(
        include_str!("clients_cases/executor_allocation_cannot_supply_an_owner.pass.rs"),
        include_str!("clients_cases/executor_allocation_cannot_supply_an_owner.fail.rs"),
    );
}

/// A resolver claim cannot be saved past its final account check.
#[test]
fn a_borrowed_job_edit_cannot_claim_later() {
    check(
        include_str!("clients_cases/a_borrowed_job_edit_cannot_claim_later.pass.rs"),
        include_str!("clients_cases/a_borrowed_job_edit_cannot_claim_later.fail.rs"),
    );
}

/// Callback creation consumes the arena selection, never a raw pending Promise.
#[test]
fn module_callbacks_require_a_result_selection() {
    check(
        include_str!("clients_cases/module_callbacks_require_a_result_selection.pass.rs"),
        include_str!("clients_cases/module_callbacks_require_a_result_selection.fail.rs"),
    );
    check(
        include_str!("clients_cases/module_callbacks_require_a_result_selection.pass.rs"),
        include_str!("clients_cases/module_callbacks_require_a_result_selection_2.fail.rs"),
    );
}

/// Neither an owned registration nor a saved generation can resolve the
/// selected Promise. The receiving heap stays borrowed through resolution.
#[test]
fn results_require_current_promise_slots() {
    check(
        include_str!("clients_cases/results_require_current_promise_slots.pass.rs"),
        include_str!("clients_cases/results_require_current_promise_slots.fail.rs"),
    );
    check(
        include_str!("clients_cases/results_require_current_promise_slots.pass.rs"),
        include_str!("clients_cases/results_require_current_promise_slots_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/results_require_current_promise_slots.pass.rs"),
        include_str!("clients_cases/results_require_current_promise_slots_3.fail.rs"),
    );
}
