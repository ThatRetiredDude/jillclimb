//! The record a host transfers is distinct from an installed private link.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A writable link cannot reassign its role, and a completion is single use.
#[test]
fn private_edits() {
    // Uninstalled private links cannot enter storage without a position.
    check(
        include_str!("private_clients_cases/private_edits.pass.rs"),
        include_str!("private_clients_cases/private_edits.fail.rs"),
    );
    check(
        include_str!("private_clients_cases/private_edits.pass.rs"),
        include_str!("private_clients_cases/private_edits_2.fail.rs"),
    );
    check(
        include_str!("private_clients_cases/private_edits.pass.rs"),
        include_str!("private_clients_cases/private_edits_3.fail.rs"),
    );
}
