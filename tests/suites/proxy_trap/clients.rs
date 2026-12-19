//! Protected internal calls have method-specific operands.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Reflect.get requires both a key and an explicit receiver policy.
#[test]
fn missing_key() {
    check(
        include_str!("clients_cases/missing_key.pass.rs"),
        include_str!("clients_cases/missing_key.fail.rs"),
    );
}

/// An arbitrary value could run conversion hooks during an internal lookup.
#[test]
fn unconverted_key() {
    check(
        include_str!("clients_cases/unconverted_key.pass.rs"),
        include_str!("clients_cases/unconverted_key.fail.rs"),
    );
}

/// Only a pending interception may issue a descriptor Has or Get request.
#[test]
fn getter_continuation_is_not_an_interception() {
    check(
        include_str!("clients_cases/getter_continuation_is_not_an_interception.pass.rs"),
        include_str!("clients_cases/getter_continuation_is_not_an_interception.fail.rs"),
    );
}

/// Resuming proxy invocation cannot replace its receiver or new target.
#[test]
fn invocation_cannot_be_reclassified() {
    check(
        include_str!("clients_cases/invocation_cannot_be_reclassified.pass.rs"),
        include_str!("clients_cases/invocation_cannot_be_reclassified.fail.rs"),
    );
}

/// Construct is available to guests but has no retained dispatcher.
#[test]
fn dispatch_requires_a_retained_function() {
    check(
        include_str!("clients_cases/dispatch_requires_a_retained_function.pass.rs"),
        include_str!("clients_cases/dispatch_requires_a_retained_function.fail.rs"),
    );
}

/// Invocation must capture the live proxy pair through the destination heap.
#[test]
fn cannot_inject_proxy_slots() {
    check(
        include_str!("clients_cases/cannot_inject_proxy_slots.pass.rs"),
        include_str!("clients_cases/cannot_inject_proxy_slots.fail.rs"),
    );
}

/// A private own-property query needs a target object and a converted key.
#[test]
fn query_operands() {
    check(
        include_str!("clients_cases/query_operands.pass.rs"),
        include_str!("clients_cases/query_operands.fail.rs"),
    );
    check(
        include_str!("clients_cases/query_operands.pass.rs"),
        include_str!("clients_cases/query_operands_2.fail.rs"),
    );
}
