//! Source literals have a smaller base domain than `parseInt`.
//! The numeric scanner commits its final rounding exactly once.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A validated formatting base can still be invalid in a source literal.
#[test]
fn literals_require_a_literal_radix() {
    check(
        include_str!("clients_cases/literals_require_a_literal_radix.pass.rs"),
        include_str!("clients_cases/literals_require_a_literal_radix.fail.rs"),
    );
}

/// A continuation cannot feed more digits after publishing the number.
#[test]
fn finished_token_cannot_resume() {
    check(
        include_str!("clients_cases/finished_token_cannot_resume.pass.rs"),
        include_str!("clients_cases/finished_token_cannot_resume.fail.rs"),
    );
}
