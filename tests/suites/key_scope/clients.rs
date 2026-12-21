//! The guest frame must report the property list it takes over.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Erasing the cursor in a guest request cannot transfer scratch storage.
#[test]
fn guest_handoff() {
    check(
        include_str!("clients_cases/guest_handoff.pass.rs"),
        include_str!("clients_cases/guest_handoff.fail.rs"),
    );
}

/// A resumed operation cannot expose the guarded cursor as a raw list.
#[test]
fn no_extraction() {
    check(
        include_str!("clients_cases/no_extraction.pass.rs"),
        include_str!("clients_cases/no_extraction.fail.rs"),
    );
}

/// Even a list-aware continuation cannot switch operations on resumption.
#[test]
fn no_substitution() {
    check(
        include_str!("clients_cases/no_substitution.pass.rs"),
        include_str!("clients_cases/no_substitution.fail.rs"),
    );
}

/// A retained cursor cannot attach another list's issuer or release boundary.
#[test]
fn frame_is_opaque() {
    check(
        include_str!("clients_cases/frame_is_opaque.pass.rs"),
        include_str!("clients_cases/frame_is_opaque.fail.rs"),
    );
}

/// Counters from independent issuers can coincide. Matching a compressed
/// frame or catalog stamp requires the issuer selected by the host type.
#[test]
fn stamps_require_their_issuer() {
    check(
        include_str!("clients_cases/stamps_require_their_issuer.pass.rs"),
        include_str!("clients_cases/stamps_require_their_issuer.fail.rs"),
    );
}

/// A compact registration stamp also needs its permanent queue issuer.
#[test]
fn registrations_require_their_issuer() {
    check(
        include_str!("clients_cases/registrations_require_their_issuer.pass.rs"),
        include_str!("clients_cases/registrations_require_their_issuer.fail.rs"),
    );
}

/// A dispatcher takes the cleanup obligation once even if its cursor is Copy.
#[test]
fn single_dispatch() {
    check(
        include_str!("clients_cases/single_dispatch.pass.rs"),
        include_str!("clients_cases/single_dispatch.fail.rs"),
    );
}

/// Suspending the list yields a reply, which cannot read or release keys
/// until the receiving heap and payer admit that particular turn.
#[test]
fn suspended_reply_is_not_a_cursor() {
    check(
        include_str!("clients_cases/suspended_reply_is_not_a_cursor.pass.rs"),
        include_str!("clients_cases/suspended_reply_is_not_a_cursor.fail.rs"),
    );
}

/// The same heap can have several consecutive own-key questions.
/// A heap-bound getter cannot stand in for the current inquiry.
#[test]
fn heap_identity_alone_cannot_answer_an_inquiry() {
    check(
        include_str!("clients_cases/heap_identity_alone_cannot_answer_an_inquiry.pass.rs"),
        include_str!("clients_cases/heap_identity_alone_cannot_answer_an_inquiry.fail.rs"),
    );
}
