//! A selected property operation never takes another call's arguments.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only the original descriptor, receiver and value may cross key conversion.
#[test]
fn retained_operands() {
    check(
        include_str!("operands_cases/retained_operands.pass.rs"),
        include_str!("operands_cases/retained_operands.fail.rs"),
    );
    check(
        include_str!("operands_cases/retained_operands.pass.rs"),
        include_str!("operands_cases/retained_operands_2.fail.rs"),
    );
    check(
        include_str!("operands_cases/retained_operands.pass.rs"),
        include_str!("operands_cases/retained_operands_3.fail.rs"),
    );
    check(
        include_str!("operands_cases/retained_operands.pass.rs"),
        include_str!("operands_cases/retained_operands_4.fail.rs"),
    );
}

/// A copied extent cannot seal an alias or determine its indexed keys.
#[test]
fn require_backing_store() {
    check(
        include_str!("operands_cases/require_backing_store.pass.rs"),
        include_str!("operands_cases/require_backing_store.fail.rs"),
    );
    check(
        include_str!("operands_cases/require_backing_store.pass.rs"),
        include_str!("operands_cases/require_backing_store_2.fail.rs"),
    );
}
