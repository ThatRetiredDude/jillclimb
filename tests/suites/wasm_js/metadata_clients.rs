//! Fuel for linear metadata work applies to one operation on specific bytes.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Metadata replies cannot carry a raw, uncharged slice.
#[test]
fn raw_reply() {
    check(
        include_str!("metadata_clients_cases/raw_reply.pass.rs"),
        include_str!("metadata_clients_cases/raw_reply.fail.rs"),
    );
}

/// A second transfer needs a separate charge even for identical bytes.
#[test]
fn repeat_copy() {
    check(
        include_str!("metadata_clients_cases/repeat_copy.pass.rs"),
        include_str!("metadata_clients_cases/repeat_copy.fail.rs"),
    );
}

/// Admission must precede exposing bytes and invalidating their mirror.
#[test]
fn copy_requires_an_uncommitted_destination() {
    check(
        include_str!("metadata_clients_cases/copy_requires_an_uncommitted_destination.pass.rs"),
        include_str!("metadata_clients_cases/copy_requires_an_uncommitted_destination.fail.rs"),
    );
}

/// A caller cannot combine a validated index with arbitrary backing bytes.
#[test]
fn fabricated_view() {
    check(
        include_str!("metadata_clients_cases/fabricated_view.pass.rs"),
        include_str!("metadata_clients_cases/fabricated_view.fail.rs"),
    );
}

/// Counting and looking up a section are two separately charged walks.
#[test]
fn repeat_scan() {
    check(
        include_str!("metadata_clients_cases/repeat_scan.pass.rs"),
        include_str!("metadata_clients_cases/repeat_scan.fail.rs"),
    );
}

/// A raw import and a different module's view cannot stand in for a charge.
#[test]
fn uncharged_import() {
    check(
        include_str!("metadata_clients_cases/uncharged_import.pass.rs"),
        include_str!("metadata_clients_cases/uncharged_import.fail.rs"),
    );
}

/// A second invocation of the compatibility check needs another charge.
#[test]
fn repeat_import() {
    check(
        include_str!("metadata_clients_cases/repeat_import.pass.rs"),
        include_str!("metadata_clients_cases/repeat_import.fail.rs"),
    );
}

/// A mutable projection of the index cannot mint an import walk.
#[test]
fn unchecked_imports() {
    check(
        include_str!("metadata_clients_cases/unchecked_imports.pass.rs"),
        include_str!("metadata_clients_cases/unchecked_imports.fail.rs"),
    );
}

/// A pending copy cannot outlive or replace the store that paid for it.
#[test]
fn swap_before_copy() {
    check(
        include_str!("metadata_clients_cases/swap_before_copy.pass.rs"),
        include_str!("metadata_clients_cases/swap_before_copy.fail.rs"),
    );
}

/// A deferred walk cannot release its paying store before inspection.
#[test]
fn swap_before_walk() {
    check(
        include_str!("metadata_clients_cases/swap_before_walk.pass.rs"),
        include_str!("metadata_clients_cases/swap_before_walk.fail.rs"),
    );
}

/// A funded import cannot escape its inspection for deferred validation.
#[test]
fn defer_import() {
    check(
        include_str!("metadata_clients_cases/defer_import.pass.rs"),
        include_str!("metadata_clients_cases/defer_import.fail.rs"),
    );
}
