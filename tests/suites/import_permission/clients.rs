//! Permission to request imports is distinct from unrelated host services.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Permission and provider selection need no storage, cancellation or clock.
#[test]
fn standalone_provider() {
    check(
        include_str!("clients_cases/standalone_provider.pass.rs"),
        include_str!("clients_cases/standalone_provider.fail.rs"),
    );
}

/// A general host bound cannot select or consult a dynamic import permission.
#[test]
fn host_has_no_import_authority() {
    check(
        include_str!("clients_cases/host_has_no_import_authority.pass.rs"),
        include_str!("clients_cases/host_has_no_import_authority.fail.rs"),
    );
}

/// Execution cannot resample permission after guest callbacks or suspension.
#[test]
fn only_creation_and_restore_can_sample() {
    check(
        include_str!("clients_cases/only_creation_and_restore_can_sample.pass.rs"),
        include_str!("clients_cases/only_creation_and_restore_can_sample.fail.rs"),
    );
}

/// A raw or restored queue record cannot expose its specifier to a loader.
#[test]
fn request_requires_admission() {
    check(
        include_str!("clients_cases/request_requires_admission.pass.rs"),
        include_str!("clients_cases/request_requires_admission.fail.rs"),
    );
}

/// Admission stops being usable as soon as the queue can change.
#[test]
fn admission_borrows_the_queue() {
    check(
        include_str!("clients_cases/admission_borrows_the_queue.pass.rs"),
        include_str!("clients_cases/admission_borrows_the_queue.fail.rs"),
    );
}

/// No module completion can target a secondary realm.
#[test]
fn module_completion_has_no_callback_realm() {
    check(
        include_str!("clients_cases/module_completion_has_no_callback_realm.pass.rs"),
        include_str!("clients_cases/module_completion_has_no_callback_realm.fail.rs"),
    );
}

/// Publishing metadata never grants permission to reset a module's identity.
#[test]
fn metadata_cannot_be_reset() {
    check(
        include_str!("clients_cases/metadata_cannot_be_reset.pass.rs"),
        include_str!("clients_cases/metadata_cannot_be_reset.fail.rs"),
    );
}
