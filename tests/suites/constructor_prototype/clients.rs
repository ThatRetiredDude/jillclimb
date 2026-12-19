//! A prototype reply cannot replace the constructor or its realm fallback.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only the lookup issued for the property read can finish it.
#[test]
fn reply_cannot_redirect_get_function_realm() {
    check(
        include_str!("clients_cases/reply_cannot_redirect_get_function_realm.pass.rs"),
        include_str!("clients_cases/reply_cannot_redirect_get_function_realm.fail.rs"),
    );
    check(
        include_str!("clients_cases/reply_cannot_redirect_get_function_realm.pass.rs"),
        include_str!("clients_cases/reply_cannot_redirect_get_function_realm_2.fail.rs"),
    );
}
