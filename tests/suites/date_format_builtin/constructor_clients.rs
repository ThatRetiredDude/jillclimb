//! Persistent date formatters require a complete constructor request.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A general request cannot replace the admitted constructor or its settings.
#[test]
fn persistent_settings() {
    check(
        include_str!("constructor_clients_cases/persistent_settings.pass.rs"),
        include_str!("constructor_clients_cases/persistent_settings.fail.rs"),
    );
    check(
        include_str!("constructor_clients_cases/persistent_settings.pass.rs"),
        include_str!("constructor_clients_cases/persistent_settings_2.fail.rs"),
    );
}

/// A formatter reply cannot supply a replacement receiver or argument list.
#[test]
fn original_inputs() {
    check(
        include_str!("constructor_clients_cases/original_inputs.pass.rs"),
        include_str!("constructor_clients_cases/original_inputs.fail.rs"),
    );
}
