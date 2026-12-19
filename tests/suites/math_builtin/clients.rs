//! Math callbacks distinguish retained operands from frame reads.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A fixed conversion cannot be paired with fresh operands.
#[test]
fn only_variadic_replies_accept_a_frame() {
    check(
        include_str!("clients_cases/only_variadic_replies_accept_a_frame.pass.rs"),
        include_str!("clients_cases/only_variadic_replies_accept_a_frame.fail.rs"),
    );
}

/// Even a variadic conversion does not accept a replacement receiver or call target.
#[test]
fn numeric_reply_preserves_call() {
    check(
        include_str!("clients_cases/numeric_reply_preserves_call.pass.rs"),
        include_str!("clients_cases/numeric_reply_preserves_call.fail.rs"),
    );
}
