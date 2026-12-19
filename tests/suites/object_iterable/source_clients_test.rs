//! External clients of group-by acquisition.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Opening the iterator cannot substitute a different item source after validation.
#[test]
fn opening_uses_the_checked_items() {
    check(
        include_str!("source_clients_test_cases/opening_uses_the_checked_items.pass.rs"),
        include_str!("source_clients_test_cases/opening_uses_the_checked_items.fail.rs"),
    );
}
