//! Rust reports derive errors at the invocation, so each edit spans one item.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Declaration order must never supply a missing wire tag.
#[test]
fn explicit_tags() {
    check(
        include_str!("derive_cases/explicit_tags.pass.rs"),
        include_str!("derive_cases/explicit_tags.fail.rs"),
    );
}

/// Each tag must identify exactly one variant.
#[test]
fn distinct_tags() {
    check(
        include_str!("derive_cases/explicit_tags.pass.rs"),
        include_str!("derive_cases/distinct_tags.fail.rs"),
    );
}

/// Renaming cannot alias a sibling's persisted field.
#[test]
fn distinct_names() {
    check(
        include_str!("derive_cases/distinct_names.pass.rs"),
        include_str!("derive_cases/distinct_names.fail.rs"),
    );
}

/// Opting into validation requires a handwritten validator.
#[test]
fn missing_validator() {
    check(
        include_str!("derive_cases/distinct_names.pass.rs"),
        include_str!("derive_cases/missing_validator.fail.rs"),
    );
}
