//! Clients of the lowering passes.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A raw host view cannot enter even the sizing pass.
#[test]
fn requires_postorder() {
    check(
        include_str!("clients_cases/requires_postorder.pass.rs"),
        include_str!("clients_cases/requires_postorder.fail.rs"),
    );
}

/// Checked links cannot be invalidated while a pass can still use the view.
#[test]
fn immutable_links() {
    check(
        include_str!("clients_cases/requires_postorder.pass.rs"),
        include_str!("clients_cases/immutable_links.fail.rs"),
    );
}

/// A second host view cannot replace the one whose links were checked.
#[test]
fn cannot_replace_children() {
    check(
        include_str!("clients_cases/requires_postorder.pass.rs"),
        include_str!("clients_cases/cannot_replace_children.fail.rs"),
    );
}

/// A syntax-specific continuation cannot pop a different frame's cleanup.
#[test]
fn cannot_pop_another_continuation() {
    check(
        include_str!("clients_cases/cannot_pop_another_continuation.pass.rs"),
        include_str!("clients_cases/cannot_pop_another_continuation.fail.rs"),
    );
}

/// A continuation cannot construct an exit independently of scope entry.
#[test]
fn cannot_fabricate_scope_exit() {
    check(
        include_str!("clients_cases/cannot_pop_another_continuation.pass.rs"),
        include_str!("clients_cases/cannot_fabricate_scope_exit.fail.rs"),
    );
}

/// A pass cannot supply a detached encoding to reinterpret another literal.
#[test]
fn no_detached_encoding() {
    check(
        include_str!("clients_cases/no_detached_encoding.pass.rs"),
        include_str!("clients_cases/no_detached_encoding.fail.rs"),
    );
}

/// The decoded suffix cannot be replaced with unchecked flags.
#[test]
fn checked_flags() {
    check(
        include_str!("clients_cases/checked_flags.pass.rs"),
        include_str!("clients_cases/checked_flags.fail.rs"),
    );
}
