//! A generic property continuation cannot stand in for a restricted operation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A suspended property read has not checked the original constructor.
#[test]
fn legacy_setter_requires_its_own_continuation() {
    check(
        include_str!("clients_cases/legacy_setter_requires_its_own_continuation.pass.rs"),
        include_str!("clients_cases/legacy_setter_requires_its_own_continuation.fail.rs"),
    );
}

/// An index conversion cannot resume an unrelated lookup or property write.
#[test]
fn index_conversion_carries_only_number_work() {
    check(
        include_str!("clients_cases/index_conversion_carries_only_number_work.pass.rs"),
        include_str!("clients_cases/index_conversion_carries_only_number_work.fail.rs"),
    );
}

/// A raw flags read cannot discard a pending toString suffix.
#[test]
fn flags_read_requires_its_own_continuation() {
    check(
        include_str!("clients_cases/flags_read_requires_its_own_continuation.pass.rs"),
        include_str!("clients_cases/flags_read_requires_its_own_continuation.fail.rs"),
    );
}
