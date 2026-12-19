//! Enclosing handlers cannot be hidden with an invented search range.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only a program body may supply the bounds of an instruction site.
#[test]
fn cannot_skip_outer_handler() {
    check(
        include_str!("clients_cases/cannot_skip_outer_handler.pass.rs"),
        include_str!("clients_cases/cannot_skip_outer_handler.fail.rs"),
    );
}
