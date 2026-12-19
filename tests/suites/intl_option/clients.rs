//! Compile both sides of the Intl continuation and publication boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A getter continuation cannot enter a required argument frame.
#[test]
fn conversion_excludes_getters() {
    check(
        include_str!("clients_cases/conversion_excludes_getters.pass.rs"),
        include_str!("clients_cases/conversion_excludes_getters.fail.rs"),
    );
}

/// A missing option cannot become a successful argument conversion.
#[test]
fn supplied_values_are_present() {
    check(
        include_str!("clients_cases/supplied_values_are_present.pass.rs"),
        include_str!("clients_cases/supplied_values_are_present.fail.rs"),
    );
}

/// The standalone number resolver cannot receive a plural result.
#[test]
fn number_only_destination() {
    check(
        include_str!("clients_cases/number_only_destination.pass.rs"),
        include_str!("clients_cases/number_only_destination.fail.rs"),
    );
}

/// A guest value cannot escape a render that may still roll back.
#[test]
fn staged_value_requires_publication() {
    check(
        include_str!("clients_cases/staged_value_requires_publication.pass.rs"),
        include_str!("clients_cases/staged_value_requires_publication.fail.rs"),
    );
}
