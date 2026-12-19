//! Ownership and admission at the paired restore boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A live bridge keeps its catalog alive and exclusively borrowed.
#[test]
fn code_outlives_loaded_bridge() {
    check(
        include_str!("restore_clients_cases/code_outlives_loaded_bridge.pass.rs"),
        include_str!("restore_clients_cases/code_outlives_loaded_bridge.fail.rs"),
    );
}

/// Implementing append-only retention cannot authorize restore.
#[test]
fn restore_requires_module_admission() {
    check(
        include_str!("restore_clients_cases/restore_requires_module_admission.pass.rs"),
        include_str!("restore_clients_cases/restore_requires_module_admission.fail.rs"),
    );
}

/// The decoder's reservation capability does not authorize permanent retention.
#[test]
fn admission_cannot_publish_a_module() {
    check(
        include_str!("restore_clients_cases/admission_cannot_publish_a_module.pass.rs"),
        include_str!("restore_clients_cases/admission_cannot_publish_a_module.fail.rs"),
    );
}

/// Decoding code and guest state does not produce an executable service.
#[test]
fn restore_requires_a_fresh_grant() {
    check(
        include_str!("restore_clients_cases/code_outlives_loaded_bridge.pass.rs"),
        include_str!("restore_clients_cases/restore_requires_a_fresh_grant.fail.rs"),
    );
}

/// A header alone never authorizes a rebind, even if it names a valid handle.
#[test]
fn header_cannot_grant_service() {
    check(
        include_str!("restore_clients_cases/header_cannot_grant_service.pass.rs"),
        include_str!("restore_clients_cases/header_cannot_grant_service.fail.rs"),
    );
}

/// Another restore cannot replace a catalog while a bridge borrows its code.
#[test]
fn replace_restored_code() {
    check(
        include_str!("restore_clients_cases/replace_restored_code.pass.rs"),
        include_str!("restore_clients_cases/replace_restored_code.fail.rs"),
    );
}
