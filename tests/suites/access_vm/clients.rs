//! External users of property access continuations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Resuming a key conversion without its integer table is not an access
/// to a property whose key is already known.
#[test]
fn converted_access_cannot_take_a_pending_key() {
    check(
        include_str!("clients_cases/converted_access_cannot_take_a_pending_key.pass.rs"),
        include_str!("clients_cases/converted_access_cannot_take_a_pending_key.fail.rs"),
    );
}
