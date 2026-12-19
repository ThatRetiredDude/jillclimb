//! Paired clients for the asynchronous embedding contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An otherwise valid runtime cannot return a thread-local extension future.
/// Only the state inside the returned future changes between the two clients.
#[test]
fn extension_future_must_be_send() {
    check(
        include_str!("test_cases/extension_future_must_be_send.pass.rs"),
        include_str!("test_cases/extension_future_must_be_send.fail.rs"),
    );
}

/// Restore borrows a mutable codec exclusively. Its fields may be !Sync,
/// but a codec tied to one thread could not move with a pending restore.
#[test]
fn snapshot_reader_needs_send_only() {
    check(
        include_str!("test_cases/snapshot_reader_needs_send_only.pass.rs"),
        include_str!("test_cases/snapshot_reader_needs_send_only.fail.rs"),
    );
}

/// An unpolled request still owns its admission closure even when the
/// future produced by that closure contains no thread-local data.
#[test]
fn admission_closure_must_be_send() {
    check(
        include_str!("test_cases/admission_closure_must_be_send.pass.rs"),
        include_str!("test_cases/admission_closure_must_be_send.fail.rs"),
    );
}

/// A request created after admission must also be Send. A thread-local
/// response inside a Ready future remains part of the future until polled.
#[test]
fn admitted_request_must_be_send() {
    check(
        include_str!("test_cases/admitted_request_must_be_send.pass.rs"),
        include_str!("test_cases/admitted_request_must_be_send.fail.rs"),
    );
}

/// Grammar providers cannot access the other provider's storage.
/// Each original request is movable without any execution services.
#[test]
fn grammar_services_are_independent() {
    check(
        include_str!("test_cases/grammar_services_are_independent.pass.rs"),
        include_str!("test_cases/grammar_services_are_independent.fail.rs"),
    );
    check(
        include_str!("test_cases/grammar_services_are_independent.pass.rs"),
        include_str!("test_cases/grammar_services_are_independent_2.fail.rs"),
    );
}

/// Compiling a movable program grants no clock, entropy, dynamic
/// compilation, module import, secondary realm or execution stack access.
/// Each selector must also compile with its explicit service bound.
#[test]
fn compilation_needs_no_execution_services() {
    check(
        include_str!("test_cases/compilation_needs_no_execution_services.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_2.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_2.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_3.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_3.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_4.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_4.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_5.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_5.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_6.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_6.fail.rs"),
    );
    check(
        include_str!("test_cases/compilation_needs_no_execution_services_7.pass.rs"),
        include_str!("test_cases/compilation_needs_no_execution_services_7.fail.rs"),
    );
}

/// Neither a match service nor a pattern service has access to the
/// other's storage. Both return movable futures without any other services.
#[test]
fn pattern_and_match_services_are_independent() {
    check(
        include_str!("test_cases/pattern_and_match_services_are_independent.pass.rs"),
        include_str!("test_cases/pattern_and_match_services_are_independent.fail.rs"),
    );
    check(
        include_str!("test_cases/pattern_and_match_services_are_independent.pass.rs"),
        include_str!("test_cases/pattern_and_match_services_are_independent_2.fail.rs"),
    );
}

/// The embedding lock must be shareable even when its payload is movable
/// but thread-local references to the payload cannot cross threads.
#[test]
fn lock_protects_send_only_state() {
    check(
        include_str!("test_cases/lock_protects_send_only_state.pass.rs"),
        include_str!("test_cases/lock_protects_send_only_state.fail.rs"),
    );
}
