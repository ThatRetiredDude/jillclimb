//! Descriptor field presence and dispatch authority at the crate boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Empty kind-specific changes previously disagreed with generic changes on exotic objects.
#[test]
fn absence_is_generic() {
    check(
        include_str!("clients_cases/absence_is_generic.pass.rs"),
        include_str!("clients_cases/absence_is_generic.fail.rs"),
    );
    check(
        include_str!("clients_cases/absence_is_generic.pass.rs"),
        include_str!("clients_cases/absence_is_generic_2.fail.rs"),
    );
}

/// An ordinary getter continuation cannot dispatch a proxy trap and a pending
/// interception cannot consume a return value before dispatch.
#[test]
fn trap_dispatch_precedes_return() {
    check(
        include_str!("clients_cases/trap_dispatch_precedes_return.pass.rs"),
        include_str!("clients_cases/trap_dispatch_precedes_return.fail.rs"),
    );
    check(
        include_str!("clients_cases/trap_dispatch_precedes_return.pass.rs"),
        include_str!("clients_cases/trap_dispatch_precedes_return_2.fail.rs"),
    );
}

/// Internal definitions choose their own prototype. External callers cannot
/// switch internal requests to guest-visible descriptors or vice versa.
#[test]
fn exposure_is_private() {
    check(
        include_str!("clients_cases/exposure_is_private.pass.rs"),
        include_str!("clients_cases/exposure_is_private.fail.rs"),
    );
}
