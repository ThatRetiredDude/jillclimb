//! Resuming a callback cannot replace the original invocation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Receiver coercion cannot change String construction into a call.
#[test]
fn original_operands() {
    check(
        include_str!("clients_cases/original_operands.pass.rs"),
        include_str!("clients_cases/original_operands.fail.rs"),
    );
}

/// A reply that may still require scratch storage cannot enter the ordinary path.
#[test]
fn replacement_replies() {
    check(
        include_str!("clients_cases/replacement_replies.pass.rs"),
        include_str!("clients_cases/replacement_replies.fail.rs"),
    );
    check(
        include_str!("clients_cases/replacement_replies.pass.rs"),
        include_str!("clients_cases/replacement_replies_2.fail.rs"),
    );
}
