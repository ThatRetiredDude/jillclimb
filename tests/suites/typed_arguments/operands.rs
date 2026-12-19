//! Argument conversion preserves the operation selected by dispatch.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An unrelated method cannot silently take the indexOf path.
#[test]
fn closed_search() {
    check(
        include_str!("operands_cases/closed_search.pass.rs"),
        include_str!("operands_cases/closed_search.fail.rs"),
    );
}

/// Resuming a conversion cannot substitute a wanted or replacement value.
#[test]
fn resume_without_arguments() {
    check(
        include_str!("operands_cases/resume_without_arguments.pass.rs"),
        include_str!("operands_cases/resume_without_arguments.fail.rs"),
    );
}
