//! A work frame accepts only the methods implemented by its handler.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Ordinary regular expression calls cannot be routed through a scratch window.
#[test]
fn regexp_method() {
    check(
        include_str!("clients_cases/regexp_method.pass.rs"),
        include_str!("clients_cases/regexp_method.fail.rs"),
    );
}

/// A sort continuation cannot select an unrelated array operation.
#[test]
fn sort_method() {
    check(
        include_str!("clients_cases/sort_method.pass.rs"),
        include_str!("clients_cases/sort_method.fail.rs"),
    );
    check(
        include_str!("clients_cases/sort_method.pass.rs"),
        include_str!("clients_cases/sort_method_2.fail.rs"),
    );
}

/// Scratch preparation cannot be skipped or answered with a guest completion.
#[test]
fn distinct_work_replies() {
    check(
        include_str!("clients_cases/distinct_work_replies.pass.rs"),
        include_str!("clients_cases/distinct_work_replies.fail.rs"),
    );
    check(
        include_str!("clients_cases/distinct_work_replies.pass.rs"),
        include_str!("clients_cases/distinct_work_replies_2.fail.rs"),
    );
}

/// Re-entering a parked operation needs live frame slots, not a peer call's slice.
#[test]
fn reply_needs_live_slots() {
    check(
        include_str!("clients_cases/reply_needs_live_slots.pass.rs"),
        include_str!("clients_cases/reply_needs_live_slots.fail.rs"),
    );
}

/// A scratch request cannot discard the argument slice before handoff.
#[test]
fn preparation_needs_live_slots() {
    check(
        include_str!("clients_cases/preparation_needs_live_slots.pass.rs"),
        include_str!("clients_cases/preparation_needs_live_slots.fail.rs"),
    );
}
