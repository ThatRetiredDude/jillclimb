//! Compile-time constraints on adapter import collection.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A partially collected list cannot start an instance.
#[test]
fn require_complete_imports() {
    check(
        include_str!("imports_cases/require_complete_imports.pass.rs"),
        include_str!("imports_cases/require_complete_imports.fail.rs"),
    );
}

/// Completion consumes the builder and prevents later changes to the list.
#[test]
fn cannot_append_after_collection() {
    check(
        include_str!("imports_cases/require_complete_imports.pass.rs"),
        include_str!("imports_cases/cannot_append_after_collection.fail.rs"),
    );
}

/// Each list can start at most one instance, including its start side effects.
#[test]
fn cannot_reuse_imports() {
    check(
        include_str!("imports_cases/require_complete_imports.pass.rs"),
        include_str!("imports_cases/cannot_reuse_imports.fail.rs"),
    );
}
