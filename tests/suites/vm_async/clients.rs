//! Paired clients for native frame and Promise-job dispatch.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A handler and a value alone do not authorize a guest frame resumption.
#[test]
fn a_raw_handler_cannot_resume_an_await() {
    check(
        include_str!("clients_cases/a_raw_handler_cannot_resume_an_await.pass.rs"),
        include_str!("clients_cases/a_raw_handler_cannot_resume_an_await.fail.rs"),
    );
}

/// The same direct call by a Promise job cannot be dispatched twice.
#[test]
fn an_await_reaction_cannot_be_replayed() {
    check(
        include_str!("clients_cases/an_await_reaction_cannot_be_replayed.pass.rs"),
        include_str!("clients_cases/an_await_reaction_cannot_be_replayed.fail.rs"),
    );
}

/// A client cannot swap a checked reaction's handler or value for another.
#[test]
fn an_await_reaction_cannot_be_forged() {
    check(
        include_str!("clients_cases/an_await_reaction_cannot_be_forged.pass.rs"),
        include_str!("clients_cases/an_await_reaction_cannot_be_forged.fail.rs"),
    );
}

/// The current native frame selects the reply family.
#[test]
fn a_method_reply_cannot_resume_a_builtin() {
    check(
        include_str!("clients_cases/a_method_reply_cannot_resume_a_builtin.pass.rs"),
        include_str!("clients_cases/method_cannot_resume_json.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_method_reply_cannot_resume_a_builtin.pass.rs"),
        include_str!("clients_cases/a_method_reply_cannot_resume_a_builtin.fail.rs"),
    );
}

/// Only the host boundary issues a built-in invocation, for one dispatch.
#[test]
fn builtin_calls_require_single_use_admission() {
    check(
        include_str!("clients_cases/builtin_call.pass.rs"),
        include_str!("clients_cases/builtin_call_forge.fail.rs"),
    );
    check(
        include_str!("clients_cases/builtin_call_replay.pass.rs"),
        include_str!("clients_cases/builtin_call_replay.fail.rs"),
    );
}

/// Bound methods cannot consume the reply for parked work.
#[test]
fn work_reply_requires_its_dispatcher() {
    check(
        include_str!("clients_cases/work_reply.pass.rs"),
        include_str!("clients_cases/work_reply.fail.rs"),
    );
}

/// An await cannot expose raw coordinates without its issuing heap.
#[test]
fn await_arguments_require_the_issuing_heap() {
    check(
        include_str!("clients_cases/guarded_dispatch.pass.rs"),
        include_str!("clients_cases/guarded_dispatch.fail.rs"),
    );
}
