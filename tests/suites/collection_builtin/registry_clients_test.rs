//! External clients of collection owners, weak constructors and finalization registrations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A cell cannot be assembled with an unchecked self-retaining pair.
#[test]
fn unchecked_holding() {
    check(
        include_str!("registry_clients_test_cases/unchecked_holding.pass.rs"),
        include_str!("registry_clients_test_cases/unchecked_holding.fail.rs"),
    );
}

/// Validation of the weak argument must precede prototype lookup.
#[test]
fn unchecked_constructor() {
    check(
        include_str!("registry_clients_test_cases/unchecked_constructor.pass.rs"),
        include_str!("registry_clients_test_cases/unchecked_constructor.fail.rs"),
    );
}

/// A resumed weak constructor must carry its original heap and arguments.
#[test]
fn cannot_rebind_weak_constructor() {
    check(
        include_str!("registry_clients_test_cases/cannot_rebind_weak_constructor.pass.rs"),
        include_str!("registry_clients_test_cases/cannot_rebind_weak_constructor.fail.rs"),
    );
}

/// A registry head cannot outlive intervening mutations of its heap.
#[test]
fn exclusive_receiver() {
    check(
        include_str!("registry_clients_test_cases/exclusive_receiver.pass.rs"),
        include_str!("registry_clients_test_cases/exclusive_receiver.fail.rs"),
    );
}

/// The checked payer cannot be replaced while a registry operation is pending.
#[test]
fn exclusive_payer() {
    check(
        include_str!("registry_clients_test_cases/exclusive_receiver.pass.rs"),
        include_str!("registry_clients_test_cases/exclusive_payer.fail.rs"),
    );
}

/// Publishing a new head consumes the checked receiver with its old head.
#[test]
fn single_use_receiver() {
    check(
        include_str!("registry_clients_test_cases/exclusive_receiver.pass.rs"),
        include_str!("registry_clients_test_cases/single_use_receiver.fail.rs"),
    );
}

/// Public slot descriptions cannot inject a forged or stale heap link.
#[test]
fn private_registration_head() {
    check(
        include_str!("registry_clients_test_cases/private_registration_head.pass.rs"),
        include_str!("registry_clients_test_cases/private_registration_head.fail.rs"),
    );
}

/// A saved phase cannot replace a step and a callback cannot select another frame.
#[test]
fn commit_cannot_rebrand() {
    check(
        include_str!("registry_clients_test_cases/commit_cannot_rebrand.pass.rs"),
        include_str!("registry_clients_test_cases/commit_cannot_rebrand.fail.rs"),
    );
    check(
        include_str!("registry_clients_test_cases/commit_cannot_rebrand.pass.rs"),
        include_str!("registry_clients_test_cases/commit_cannot_rebrand_2.fail.rs"),
    );
}

/// A committed refund keeps its payer exclusively borrowed until the last poll.
#[test]
fn pending_retirement_borrows_the_payer() {
    check(
        include_str!("registry_clients_test_cases/pending_retirement_borrows_the_payer.pass.rs"),
        include_str!("registry_clients_test_cases/pending_retirement_borrows_the_payer.fail.rs"),
    );
}

/// Publication consumes the rollback point and exclusively borrows its tables.
#[test]
fn collection_publication_owns_both_stores() {
    check(
        include_str!("registry_clients_test_cases/collection_publication_owns_both_stores.pass.rs"),
        include_str!("registry_clients_test_cases/collection_publication_owns_both_stores.fail.rs"),
    );
    check(
        include_str!("registry_clients_test_cases/collection_publication_owns_both_stores.pass.rs"),
        include_str!(
            "registry_clients_test_cases/collection_publication_owns_both_stores_2.fail.rs"
        ),
    );
    check(
        include_str!("registry_clients_test_cases/collection_publication_owns_both_stores.pass.rs"),
        include_str!(
            "registry_clients_test_cases/collection_publication_owns_both_stores_3.fail.rs"
        ),
    );
    check(
        include_str!("registry_clients_test_cases/collection_publication_owns_both_stores.pass.rs"),
        include_str!(
            "registry_clients_test_cases/collection_publication_owns_both_stores_4.fail.rs"
        ),
    );
}

/// Committing consumes the exact step and never accepts a replacement destination.
#[test]
fn cursor_step_is_single_use() {
    check(
        include_str!("registry_clients_test_cases/cursor_step_is_single_use.pass.rs"),
        include_str!("registry_clients_test_cases/cursor_step_is_single_use.fail.rs"),
    );
    check(
        include_str!("registry_clients_test_cases/cursor_step_is_single_use.pass.rs"),
        include_str!("registry_clients_test_cases/cursor_step_is_single_use_2.fail.rs"),
    );
}

/// A suspended constructor or callback cannot receive a different invocation.
#[test]
fn cannot_substitute_call() {
    check(
        include_str!("registry_clients_test_cases/cannot_substitute_call.pass.rs"),
        include_str!("registry_clients_test_cases/cannot_substitute_call.fail.rs"),
    );
}

/// An admitted insertion keeps its heap and table borrowed and fixes its key.
#[test]
fn insertion_keeps_both_stores() {
    check(
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores.pass.rs"),
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores.fail.rs"),
    );
    check(
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores.pass.rs"),
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores_2.fail.rs"),
    );
    check(
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores.pass.rs"),
        include_str!("registry_clients_test_cases/insertion_keeps_both_stores_3.fail.rs"),
    );
}

/// A caller cannot detach a Set stage and suspend it on another heap.
#[test]
fn cannot_rebind_set_operation() {
    check(
        include_str!("registry_clients_test_cases/cannot_rebind_set_operation.pass.rs"),
        include_str!("registry_clients_test_cases/cannot_rebind_set_operation.fail.rs"),
    );
}

/// The underlying table cannot change until the cursor step commits or expires.
#[test]
fn cannot_insert_under_pending_cursor() {
    check(
        include_str!("registry_clients_test_cases/cannot_insert_under_pending_cursor.pass.rs"),
        include_str!("registry_clients_test_cases/cannot_insert_under_pending_cursor.fail.rs"),
    );
}
