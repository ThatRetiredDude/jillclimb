//! Matcher publication authority.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An unpublished matcher cannot switch fuel or cancellation authority at commit.
#[test]
fn original_budget() {
    check(
        include_str!("clients_cases/original_budget.pass.rs"),
        include_str!("clients_cases/original_budget.fail.rs"),
    );
}
