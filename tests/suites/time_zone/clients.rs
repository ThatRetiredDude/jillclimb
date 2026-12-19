//! History tables have exactly one row per primary identifier.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_compile_fail::check;

/// Omitting a generated row cannot shift the remaining histories.
#[test]
fn missing_row() {
    check(
        include_str!("clients_cases/missing_row.pass.rs"),
        include_str!("clients_cases/missing_row.fail.rs"),
    );
}

/// A requested alias cannot index the primary histories and translated names.
#[test]
fn unnormalized_link() {
    check(
        include_str!("clients_cases/unnormalized_link.pass.rs"),
        include_str!("clients_cases/unnormalized_link.fail.rs"),
    );
}

/// The full token inventory is not a primary offset table.
#[test]
fn all_spellings() {
    check(
        include_str!("clients_cases/all_spellings.pass.rs"),
        include_str!("clients_cases/all_spellings.fail.rs"),
    );
}
