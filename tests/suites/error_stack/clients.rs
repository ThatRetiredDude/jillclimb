//! Prototype setters retain the argument restriction of each intrinsic.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An iterator setter accepts arbitrary values. A stack setter needs text.
#[test]
fn stack_requires_a_string() {
    check(
        include_str!("clients_cases/stack_requires_a_string.pass.rs"),
        include_str!("clients_cases/stack_requires_a_string.fail.rs"),
    );
}
