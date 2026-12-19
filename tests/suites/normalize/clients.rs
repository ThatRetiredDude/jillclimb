//! Combining class lookup takes a decoded point, including lone surrogates.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An out-of-range value cannot masquerade as a starter with class zero.
#[test]
fn class_requires_code_point() {
    check(
        include_str!("clients_cases/class_requires_code_point.pass.rs"),
        include_str!("clients_cases/class_requires_code_point.fail.rs"),
    );
}

/// A rewrite receives only the original destination, never a replacement index.
#[test]
fn composition_is_bound_to_its_starter() {
    check(
        include_str!("clients_cases/composition_is_bound_to_its_starter.pass.rs"),
        include_str!("clients_cases/composition_is_bound_to_its_starter.fail.rs"),
    );
}

/// A producer cannot substitute a callback returning a different initialized point.
#[test]
fn emission_owns_one_cursor() {
    check(
        include_str!("clients_cases/emission_owns_one_cursor.pass.rs"),
        include_str!("clients_cases/emission_owns_one_cursor.fail.rs"),
    );
}

/// An earlier starter remains exclusive while the following marks are emitted.
#[test]
fn starter_owns_only_its_output() {
    check(
        include_str!("clients_cases/starter_owns_only_its_output.pass.rs"),
        include_str!("clients_cases/starter_owns_only_its_output.fail.rs"),
    );
}

/// The exact producer cannot report an unchecked length after composition.
#[test]
fn measured_producer_has_no_length() {
    check(
        include_str!("clients_cases/measured_producer_has_no_length.pass.rs"),
        include_str!("clients_cases/measured_producer_has_no_length.fail.rs"),
    );
}

/// Scattered marks can advance the measured cursor only once.
#[test]
fn commit_consumes_groups() {
    check(
        include_str!("clients_cases/commit_consumes_groups.pass.rs"),
        include_str!("clients_cases/commit_consumes_groups.fail.rs"),
    );
}
