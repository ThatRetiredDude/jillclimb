//! A writable collection buffer cannot duplicate a resident item.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only the table can issue a fresh cursor for a supported mode.
#[test]
fn issue_cursor() {
    check(
        include_str!("resident_clients_cases/issue_cursor.pass.rs"),
        include_str!("resident_clients_cases/issue_cursor.fail.rs"),
    );
}

/// Moving an item out leaves a default row. Neither copy nor clone can
/// keep an older version for replay at the same position.
#[test]
fn resident_row() {
    check(
        include_str!("resident_clients_cases/resident_row.pass.rs"),
        include_str!("resident_clients_cases/resident_row.fail.rs"),
    );
    check(
        include_str!("resident_clients_cases/resident_row.pass.rs"),
        include_str!("resident_clients_cases/resident_row_2.fail.rs"),
    );
}

/// A live trace excludes table replacement and is consumed by compaction.
#[test]
fn trace_excludes_replacement() {
    check(
        include_str!("resident_clients_cases/trace_excludes_replacement.pass.rs"),
        include_str!("resident_clients_cases/trace_excludes_replacement.fail.rs"),
    );
    check(
        include_str!("resident_clients_cases/trace_excludes_replacement.pass.rs"),
        include_str!("resident_clients_cases/trace_excludes_replacement_2.fail.rs"),
    );
}
