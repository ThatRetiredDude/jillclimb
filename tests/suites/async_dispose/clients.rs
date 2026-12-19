//! Disposable stack brands and cleanup continuations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An async-only action cannot be appended to a synchronous list.
/// Changing the registration brand alone cannot bypass this constraint.
#[test]
fn registration_matches_brand() {
    check(
        include_str!("clients_cases/registration_matches_brand.pass.rs"),
        include_str!("clients_cases/registration_matches_brand.fail.rs"),
    );
    check(
        include_str!("clients_cases/registration_matches_brand.pass.rs"),
        include_str!("clients_cases/registration_matches_brand_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/registration_matches_brand.pass.rs"),
        include_str!("clients_cases/registration_matches_brand_3.fail.rs"),
    );
}

/// A continuation cannot substitute the owner or switch cleanup modes.
#[test]
fn continuation_keeps_owner_and_mode() {
    check(
        include_str!("clients_cases/continuation_keeps_owner_and_mode.pass.rs"),
        include_str!("clients_cases/continuation_keeps_owner_and_mode.fail.rs"),
    );
    check(
        include_str!("clients_cases/continuation_keeps_owner_and_mode.pass.rs"),
        include_str!("clients_cases/continuation_keeps_owner_and_mode_2.fail.rs"),
    );
}

/// Replaying an existing closure cannot select the realm of a new adopt.
#[test]
fn adoption_binds_the_registering_realm() {
    check(
        include_str!("clients_cases/adoption_binds_the_registering_realm.pass.rs"),
        include_str!("clients_cases/adoption_binds_the_registering_realm.fail.rs"),
    );
}

/// Resource links belong to the heap and cannot be included in public slots.
#[test]
fn list_cannot_supply_links() {
    check(
        include_str!("clients_cases/list_cannot_supply_links.pass.rs"),
        include_str!("clients_cases/list_cannot_supply_links.fail.rs"),
    );
}

/// Brand checking a stack cannot start cleanup before disposal.
#[test]
fn cursor_requires_disposal() {
    check(
        include_str!("clients_cases/cursor_requires_disposal.pass.rs"),
        include_str!("clients_cases/cursor_requires_disposal.fail.rs"),
    );
}

/// No stage can detach the settlement callbacks or output from heap admission.
#[test]
fn settlement_requires_heap() {
    check(
        include_str!("clients_cases/settlement_requires_heap.pass.rs"),
        include_str!("clients_cases/settlement_requires_heap.fail.rs"),
    );
    check(
        include_str!("clients_cases/settlement_requires_heap.pass.rs"),
        include_str!("clients_cases/settlement_requires_heap_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/settlement_requires_heap.pass.rs"),
        include_str!("clients_cases/settlement_requires_heap_3.fail.rs"),
    );
}

/// Guest frames retain the same authority as parked native frames.
#[test]
fn guest_callbacks_keep_their_owner() {
    check(
        include_str!("clients_cases/guest_callbacks_keep_their_owner.pass.rs"),
        include_str!("clients_cases/guest_callbacks_keep_their_owner.fail.rs"),
    );
    check(
        include_str!("clients_cases/guest_callbacks_keep_their_owner.pass.rs"),
        include_str!("clients_cases/guest_callbacks_keep_their_owner_2.fail.rs"),
    );
}

/// A returned synchronous continuation cannot expose its heap-bound phase for rebinding.
#[test]
fn synchronous_reply_keeps_its_heap() {
    check(
        include_str!("clients_cases/synchronous_reply_keeps_its_heap.pass.rs"),
        include_str!("clients_cases/synchronous_reply_keeps_its_heap.fail.rs"),
    );
}

/// A disposal reply is not a new stack invocation.
#[test]
fn cleanup_reply() {
    check(
        include_str!("clients_cases/cleanup_reply.pass.rs"),
        include_str!("clients_cases/cleanup_reply.fail.rs"),
    );
    check(
        include_str!("clients_cases/cleanup_reply_2.pass.rs"),
        include_str!("clients_cases/cleanup_reply_2.fail.rs"),
    );
}

/// A completed operation cannot extract the raw result capability
/// without checking the issuing heap at settlement.
#[test]
fn terminal_capability_requires_its_heap() {
    check(
        include_str!("clients_cases/terminal_capability_requires_its_heap.pass.rs"),
        include_str!("clients_cases/terminal_capability_requires_its_heap.fail.rs"),
    );
    check(
        include_str!("clients_cases/terminal_capability_requires_its_heap.pass.rs"),
        include_str!("clients_cases/terminal_capability_requires_its_heap_2.fail.rs"),
    );
}

/// Only a funded cursor can select the realm of an adopted disposer.
#[test]
fn detached_cleanup_cannot_select_realm() {
    check(
        include_str!("clients_cases/detached_cleanup_cannot_select_realm.pass.rs"),
        include_str!("clients_cases/detached_cleanup_cannot_select_realm.fail.rs"),
    );
    check(
        include_str!("clients_cases/detached_cleanup_cannot_select_realm.pass.rs"),
        include_str!("clients_cases/detached_cleanup_cannot_select_realm_2.fail.rs"),
    );
}
