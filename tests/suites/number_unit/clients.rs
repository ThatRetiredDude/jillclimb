//! Internal Intl formatters select sanctioned units without parsing strings.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A plural spelling cannot be passed directly to the formatter.
#[test]
fn raw_spelling() {
    check(
        include_str!("clients_cases/raw_spelling.pass.rs"),
        include_str!("clients_cases/raw_spelling.fail.rs"),
    );
}
