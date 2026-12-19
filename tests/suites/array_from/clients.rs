//! Synchronous factory calls and asynchronous iteration.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A normal factory callback must not become an await, or vice versa.
#[test]
fn factory_modes() {
    check(
        include_str!("clients_cases/factory_modes.pass.rs"),
        include_str!("clients_cases/factory_modes.fail.rs"),
    );
    check(
        include_str!("clients_cases/factory_modes.pass.rs"),
        include_str!("clients_cases/factory_modes_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/factory_modes.pass.rs"),
        include_str!("clients_cases/factory_modes_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/factory_modes.pass.rs"),
        include_str!("clients_cases/factory_modes_4.fail.rs"),
    );
}
