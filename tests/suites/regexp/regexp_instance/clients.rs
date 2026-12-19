//! Host pattern buffers keep their reservation through the last use.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot take the provider's unchecked mutable view.
#[test]
fn borrow_checks_extent() {
    check(
        include_str!("clients_cases/borrow_checks_extent.pass.rs"),
        include_str!("clients_cases/borrow_checks_extent.fail.rs"),
    );
}

/// An outstanding borrow prevents releasing the charge or the backing buffer.
#[test]
fn charge_outlives_view() {
    check(
        include_str!("clients_cases/charge_outlives_view.pass.rs"),
        include_str!("clients_cases/charge_outlives_view.fail.rs"),
    );
}

/// The prepared parse cannot substitute an unmetered scratch slice.
#[test]
fn parse_uses_reserved_view() {
    check(
        include_str!("clients_cases/parse_uses_reserved_view.pass.rs"),
        include_str!("clients_cases/parse_uses_reserved_view.fail.rs"),
    );
}

/// A parsed pattern cannot refund its own live allocation through the budget.
#[test]
fn parse_protects_pattern_charge() {
    check(
        include_str!("clients_cases/parse_protects_pattern_charge.pass.rs"),
        include_str!("clients_cases/parse_protects_pattern_charge.fail.rs"),
    );
}

/// An index observation carries no authority to write a property.
#[test]
fn last_index_writes_require_a_fresh_lookup() {
    check(
        include_str!("clients_cases/last_index_writes_require_a_fresh_lookup.pass.rs"),
        include_str!("clients_cases/last_index_writes_require_a_fresh_lookup.fail.rs"),
    );
}
