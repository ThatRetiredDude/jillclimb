//! External clients of the internal reaction protocol.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A result ID alone cannot stand in for an attached disposal.
#[test]
fn disposal_reaction_needs_an_owner() {
    check(
        include_str!("clients_cases/disposal_reaction_needs_an_owner.pass.rs"),
        include_str!("clients_cases/disposal_reaction_needs_an_owner.fail.rs"),
    );
}

/// An ordinary promise resolver cannot serve as an unpublished disposal result.
#[test]
fn resolver_is_not_disposal_output() {
    check(
        include_str!("clients_cases/resolver_is_not_disposal_output.pass.rs"),
        include_str!("clients_cases/resolver_is_not_disposal_output.fail.rs"),
    );
}

/// An external client cannot reconstruct a disposal result from a promise ID.
#[test]
fn disposal_output_has_no_public_constructor() {
    check(
        include_str!("clients_cases/disposal_output_has_no_public_constructor.pass.rs"),
        include_str!("clients_cases/disposal_output_has_no_public_constructor.fail.rs"),
    );
}

/// The traced queue cannot move or admit a second source during collection.
#[test]
fn collection_borrows_the_issuing_queue() {
    check(
        include_str!("clients_cases/collection_borrows_the_issuing_queue.pass.rs"),
        include_str!("clients_cases/collection_borrows_the_issuing_queue.fail.rs"),
    );
    check(
        include_str!("clients_cases/collection_borrows_the_issuing_queue.pass.rs"),
        include_str!("clients_cases/collection_borrows_the_issuing_queue_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/collection_borrows_the_issuing_queue.pass.rs"),
        include_str!("clients_cases/collection_borrows_the_issuing_queue_3.fail.rs"),
    );
}

/// A queue's layout cannot be reused as its permanent arena identity.
#[test]
fn layout_is_distinct_from_permanent_ownership() {
    check(
        include_str!("clients_cases/layout_is_distinct_from_permanent_ownership.pass.rs"),
        include_str!("clients_cases/layout_is_distinct_from_permanent_ownership.fail.rs"),
    );
}

/// A checked reaction cursor cannot move without the job table it borrows.
#[test]
fn records_keep_the_checked_queue() {
    check(
        include_str!("clients_cases/records_keep_the_checked_queue.pass.rs"),
        include_str!("clients_cases/records_keep_the_checked_queue.fail.rs"),
    );
}
