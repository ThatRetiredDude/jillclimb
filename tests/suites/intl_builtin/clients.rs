//! Guest replies across a suspended builtin call.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A suspended formatting operation needs only its pending inputs and reply.
#[test]
fn formatting_does_not_reread_the_call() {
    check(
        include_str!("clients_cases/formatting_does_not_reread_the_call.pass.rs"),
        include_str!("clients_cases/formatting_does_not_reread_the_call.fail.rs"),
    );
}
