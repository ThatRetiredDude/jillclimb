//! Guest replies across a suspended builtin call.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Locale getters cannot replace the comparator receiver or original strings.
#[test]
fn comparison_does_not_reread_the_call() {
    check(
        include_str!("clients_cases/comparison_does_not_reread_the_call.pass.rs"),
        include_str!("clients_cases/comparison_does_not_reread_the_call.fail.rs"),
    );
}
