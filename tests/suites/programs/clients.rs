//! External clients of retained adapter installation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Clients may execute a retained adapter, but cannot designate arbitrary
/// guest bytecode as an adapter by wrapping its code ID.
#[test]
fn cannot_forge_adapter() {
    check(
        include_str!("clients_cases/cannot_forge_adapter.pass.rs"),
        include_str!("clients_cases/cannot_forge_adapter.fail.rs"),
    );
}

/// A verified image alone cannot authorize an entry without a module
/// instance or an inherited eval context.
#[test]
fn require_script_for_adapter() {
    check(
        include_str!("clients_cases/require_script_for_adapter.pass.rs"),
        include_str!("clients_cases/require_script_for_adapter.fail.rs"),
    );
}
