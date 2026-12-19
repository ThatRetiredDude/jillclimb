//! One paid transition can copy at most one item in the same sort workspace.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_compile_fail::check;

/// A merge cannot spend fuel synchronously for a trailing run.
#[test]
fn synchronous_tail() {
    check(
        include_str!("clients_cases/synchronous_tail.pass.rs"),
        include_str!("clients_cases/synchronous_tail.fail.rs"),
    );
}

/// Copying each additional item requires a new charge.
#[test]
fn repeat_write() {
    check(
        include_str!("clients_cases/repeat_write.pass.rs"),
        include_str!("clients_cases/repeat_write.fail.rs"),
    );
}

/// A transition cannot write after the merge switches to the opposite run.
#[test]
fn stale_transition() {
    check(
        include_str!("clients_cases/stale_transition.pass.rs"),
        include_str!("clients_cases/stale_transition.fail.rs"),
    );
}

/// A saved merge takes its payer and extent together from the original window.
#[test]
fn rebind_saved_payer() {
    check(
        include_str!("clients_cases/rebind_saved_payer.pass.rs"),
        include_str!("clients_cases/rebind_saved_payer.fail.rs"),
    );
}

/// An item from another workspace cannot enter the paid destination.
#[test]
fn foreign_item() {
    check(
        include_str!("clients_cases/foreign_item.pass.rs"),
        include_str!("clients_cases/foreign_item.fail.rs"),
    );
}

/// A new operand cannot be attached to an older comparison.
#[test]
fn rebind_operand() {
    check(
        include_str!("clients_cases/rebind_operand.pass.rs"),
        include_str!("clients_cases/rebind_operand.fail.rs"),
    );
}
