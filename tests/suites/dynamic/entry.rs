//! Only the matching entry point can use a verified compilation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A script or eval cannot supply the function instantiated by a constructor.
#[test]
fn function_requires_constructor() {
    check(
        include_str!("entry_cases/function_requires_constructor.pass.rs"),
        include_str!("entry_cases/function_requires_constructor.fail.rs"),
    );
}

/// An embedder cannot request eval context through the source or cache APIs.
#[test]
fn host_goals() {
    check(
        include_str!("entry_cases/host_goals.pass.rs"),
        include_str!("entry_cases/host_goals.fail.rs"),
    );
    check(
        include_str!("entry_cases/host_goals.pass.rs"),
        include_str!("entry_cases/host_goals_2.fail.rs"),
    );
    check(
        include_str!("entry_cases/host_goals.pass.rs"),
        include_str!("entry_cases/host_goals_3.fail.rs"),
    );
}

/// Structural verification alone does not prove that a caller may enter
/// the program without an inherited lexical environment.
#[test]
fn host_entry() {
    check(
        include_str!("entry_cases/host_entry.pass.rs"),
        include_str!("entry_cases/host_entry.fail.rs"),
    );
    check(
        include_str!("entry_cases/host_entry.pass.rs"),
        include_str!("entry_cases/host_entry_2.fail.rs"),
    );
}
