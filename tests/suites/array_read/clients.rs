//! Distinguish value reads from sparse array traversals.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A consumer awaiting Get cannot mistake the result of `HasProperty` for an element.
#[test]
fn sparse_reads_need_their_own_continuation() {
    check(
        include_str!("clients_cases/sparse_reads_need_their_own_continuation.pass.rs"),
        include_str!("clients_cases/sparse_reads_need_their_own_continuation.fail.rs"),
    );
}

/// A receiver's Has reply is a presence check even if its boolean is also
/// a valid JavaScript value.
#[test]
fn receiver_get_cannot_be_replaced_with_has() {
    check(
        include_str!("clients_cases/receiver_get_cannot_be_replaced_with_has.pass.rs"),
        include_str!("clients_cases/receiver_get_cannot_be_replaced_with_has.fail.rs"),
    );
}

/// A successful presence test must read the same index from the original
/// receiver even if the interceptor changed its prototype.
#[test]
fn cannot_redirect_get_after_has() {
    check(
        include_str!("clients_cases/cannot_redirect_get_after_has.pass.rs"),
        include_str!("clients_cases/cannot_redirect_get_after_has.fail.rs"),
    );
}

/// Unlike an object-only read, a traversal can expose the receiver to a getter.
#[test]
fn primitive_traversal_requires_a_receiver_slot() {
    check(
        include_str!("clients_cases/primitive_traversal_requires_a_receiver_slot.pass.rs"),
        include_str!("clients_cases/primitive_traversal_requires_a_receiver_slot.fail.rs"),
    );
}
