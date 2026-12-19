//! Resumed array operations retain their original receiver and new target.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_compile_fail::check;

/// Only the stack arguments of variadic operations are borrowed again.
#[test]
fn no_replacement_call() {
    check(
        include_str!("clients_cases/no_replacement_call.pass.rs"),
        include_str!("clients_cases/no_replacement_call.fail.rs"),
    );
}
