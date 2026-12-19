//! Compile the lifetime boundaries of a suspended static import.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither graph nor reservation can be replaced between two grants.
#[test]
fn static_walk_keeps_its_inputs() {
    // Checking only the suffix cannot prove that earlier grants match saved edges.
    check(
        include_str!("clients_cases/static_walk_keeps_its_inputs.pass.rs"),
        include_str!("clients_cases/static_walk_keeps_its_inputs.fail.rs"),
    );
    check(
        include_str!("clients_cases/static_walk_keeps_its_inputs.pass.rs"),
        include_str!("clients_cases/static_walk_keeps_its_inputs_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/static_walk_keeps_its_inputs.pass.rs"),
        include_str!("clients_cases/static_walk_keeps_its_inputs_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/static_walk_keeps_its_inputs.pass.rs"),
        include_str!("clients_cases/static_walk_keeps_its_inputs_4.fail.rs"),
    );
}

/// A retained identity cannot be attached to another borrowed source.
#[test]
fn loader_identity_requires_the_issued_image() {
    check(
        include_str!("clients_cases/loader_identity_requires_the_issued_image.pass.rs"),
        include_str!("clients_cases/loader_identity_requires_the_issued_image.fail.rs"),
    );
}

/// A prepared link has one destination and can commit only once.
#[test]
fn a_pending_link_keeps_its_destination() {
    check(
        include_str!("clients_cases/a_pending_link_keeps_its_destination.pass.rs"),
        include_str!("clients_cases/a_pending_link_keeps_its_destination.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_pending_link_keeps_its_destination.pass.rs"),
        include_str!("clients_cases/a_pending_link_keeps_its_destination_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_pending_link_keeps_its_destination.pass.rs"),
        include_str!("clients_cases/a_pending_link_keeps_its_destination_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/a_pending_link_keeps_its_destination.pass.rs"),
        include_str!("clients_cases/a_pending_link_keeps_its_destination_4.fail.rs"),
    );
}

/// Declarations cannot observe another registry through the installed image.
#[test]
fn installation_holds_the_issuing_table() {
    // The host view may cancel the operation. The payer must be able to
    // latch that stop before installation links the two destinations.
    check(
        include_str!("clients_cases/installation_holds_the_issuing_table.pass.rs"),
        include_str!("clients_cases/installation_holds_the_issuing_table.fail.rs"),
    );
    check(
        include_str!("clients_cases/installation_holds_the_issuing_table.pass.rs"),
        include_str!("clients_cases/installation_holds_the_issuing_table_2.fail.rs"),
    );
}

/// A public registry key cannot claim a heap or create import.meta.
#[test]
fn heap_publication_requires_the_table() {
    check(
        include_str!("clients_cases/heap_publication_requires_the_table.pass.rs"),
        include_str!("clients_cases/heap_publication_requires_the_table.fail.rs"),
    );
    check(
        include_str!("clients_cases/heap_publication_requires_the_table.pass.rs"),
        include_str!("clients_cases/heap_publication_requires_the_table_2.fail.rs"),
    );
}

/// A referrer ID can outlive collection. Its borrowed program cannot.
#[test]
fn source_image_excludes_relocation() {
    check(
        include_str!("clients_cases/source_image_excludes_relocation.pass.rs"),
        include_str!("clients_cases/source_image_excludes_relocation.fail.rs"),
    );
    check(
        include_str!("clients_cases/source_image_excludes_relocation.pass.rs"),
        include_str!("clients_cases/source_image_excludes_relocation_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/source_image_excludes_relocation.pass.rs"),
        include_str!("clients_cases/source_image_excludes_relocation_3.fail.rs"),
    );
}
