//! Typed scheduling rights and lifetimes in the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Enrollment is exclusive. A realm cannot outlive its borrowed queue,
/// and two active queues cannot borrow the same slots.
#[test]
fn membership_is_exclusive_and_borrowed() {
    check(
        include_str!("clients_cases/membership_is_exclusive_and_borrowed.pass.rs"),
        include_str!("clients_cases/membership_is_exclusive_and_borrowed.fail.rs"),
    );
    check(
        include_str!("clients_cases/membership_is_exclusive_and_borrowed.pass.rs"),
        include_str!("clients_cases/membership_is_exclusive_and_borrowed_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/membership_is_exclusive_and_borrowed.pass.rs"),
        include_str!("clients_cases/membership_is_exclusive_and_borrowed_3.fail.rs"),
    );
}

/// The live notification flag may travel with the task. A host cannot
/// retain the signal after its registration might have been released.
#[test]
fn signal_cannot_escape_its_registration() {
    check(
        include_str!("clients_cases/signal_cannot_escape_its_registration.pass.rs"),
        include_str!("clients_cases/signal_cannot_escape_its_registration.fail.rs"),
    );
}

/// Changing only the scheduler's future from Send to thread-local must
/// reject the host implementation even if no concrete realm executes it.
#[test]
fn scheduler_future_must_be_send() {
    check(
        include_str!("clients_cases/scheduler_future_must_be_send.pass.rs"),
        include_str!("clients_cases/scheduler_future_must_be_send.fail.rs"),
    );
}

/// The VM cannot expire a promise without polling its deadline, retarget
/// a selected wake, or deliver it twice.
#[test]
fn wake_requires_a_unique_selection() {
    check(
        include_str!("clients_cases/wake_requires_a_unique_selection.pass.rs"),
        include_str!("clients_cases/wake_requires_a_unique_selection.fail.rs"),
    );
    check(
        include_str!("clients_cases/wake_requires_a_unique_selection.pass.rs"),
        include_str!("clients_cases/wake_requires_a_unique_selection_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/wake_requires_a_unique_selection.pass.rs"),
        include_str!("clients_cases/wake_requires_a_unique_selection_3.fail.rs"),
    );
}

/// A grant may outlive the initiating scope. Rust must keep its identity
/// source reserved and prevent recycling the issuer's address.
#[test]
fn block_identity_source_cannot_be_temporary() {
    check(
        include_str!("clients_cases/block_identity_source_cannot_be_temporary.pass.rs"),
        include_str!("clients_cases/block_identity_source_cannot_be_temporary.fail.rs"),
    );
}

/// An escrow reply cannot omit its block or replace it after construction.
#[test]
fn escrow_reply_borrows_its_retained_block() {
    check(
        include_str!("clients_cases/escrow_reply_borrows_its_retained_block.pass.rs"),
        include_str!("clients_cases/escrow_reply_borrows_its_retained_block.fail.rs"),
    );
    check(
        include_str!("clients_cases/escrow_reply_borrows_its_retained_block.pass.rs"),
        include_str!("clients_cases/escrow_reply_borrows_its_retained_block_2.fail.rs"),
    );
}

/// Only exclusive destruction can reclaim all registrations. A live
/// synchronous lease still borrows its owner after shared retirement.
#[test]
fn sleep_keeps_its_owner_alive() {
    check(
        include_str!("clients_cases/sleep_keeps_its_owner_alive.pass.rs"),
        include_str!("clients_cases/sleep_keeps_its_owner_alive.fail.rs"),
    );
}

/// Callers may observe the count but cannot retarget an issued delivery.
#[test]
fn local_delivery_requires_the_selected_batch() {
    check(
        include_str!("clients_cases/local_delivery_requires_the_selected_batch.pass.rs"),
        include_str!("clients_cases/local_delivery_requires_the_selected_batch.fail.rs"),
    );
    check(
        include_str!("clients_cases/local_delivery_requires_the_selected_batch.pass.rs"),
        include_str!("clients_cases/local_delivery_requires_the_selected_batch_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/local_delivery_requires_the_selected_batch.pass.rs"),
        include_str!("clients_cases/local_delivery_requires_the_selected_batch_3.fail.rs"),
    );
}

/// Retargeting an admitted participant or relaxing its first-use condition
/// would let another heap consume a registered Promise.
#[test]
fn a_participant_keeps_its_registration_condition() {
    check(
        include_str!("clients_cases/a_participant_keeps_its_registration_condition.pass.rs"),
        include_str!("clients_cases/a_participant_keeps_its_registration_condition.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_participant_keeps_its_registration_condition.pass.rs"),
        include_str!("clients_cases/a_participant_keeps_its_registration_condition_2.fail.rs"),
    );
}

/// Seeing the queue enrollment does not grant a right to consume its jobs.
#[test]
fn enrollment_cannot_remove_a_waiter() {
    check(
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter.pass.rs"),
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter.fail.rs"),
    );
    check(
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter.pass.rs"),
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter.pass.rs"),
        include_str!("clients_cases/enrollment_cannot_remove_a_waiter_3.fail.rs"),
    );
}

/// A stale participant cannot strip its first-use check and select local jobs.
#[test]
fn notification_requires_the_participant() {
    check(
        include_str!("clients_cases/notification_requires_the_participant.pass.rs"),
        include_str!("clients_cases/notification_requires_the_participant.fail.rs"),
    );
}

/// Cleanup credits belong to the enrolling account throughout the agent's life.
#[test]
fn enrolling_account_cannot_be_replaced() {
    check(
        include_str!("clients_cases/enrolling_account_cannot_be_replaced.pass.rs"),
        include_str!("clients_cases/enrolling_account_cannot_be_replaced.fail.rs"),
    );
}
