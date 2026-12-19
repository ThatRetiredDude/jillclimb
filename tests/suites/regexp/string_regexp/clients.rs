//! Resuming a callback cannot replace the original invocation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A pattern getter already owns the subject and hook arguments.
#[test]
fn original_operands() {
    check(
        include_str!("clients_cases/original_operands.pass.rs"),
        include_str!("clients_cases/original_operands.fail.rs"),
    );
}
