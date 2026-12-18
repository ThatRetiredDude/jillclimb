#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Skip holes without losing their indices or trailing length, and let
/// an array opt out of spreading. Primitive arguments never spread.
#[test]
fn sparse_and_primitive_items() {
    check(include_str!("cases/sparse_and_primitive_items.js"));
}

/// A generic spreadable receiver resolves its inherited flag, length,
/// numeric coercion, and index getters in order before the next item.
#[test]
fn generic_effect_order() {
    check(include_str!("cases/generic_effect_order.js"));
}

/// A species target receives data properties without running indexed
/// setters. Its final length setter sees all copied values.
#[test]
fn species_target() {
    check(include_str!("cases/species_target.js"));
}

/// Overflow is a `TypeError` before the first indexed read. Getter
/// exceptions retain their identity across the native frame.
#[test]
fn abrupt_items() {
    check(include_str!("cases/abrupt_items.js"));
}

/// Primitive receivers become objects, and an inherited getter observes
/// the same wrapper that is later appended or spread.
#[test]
fn boxed_receiver() {
    check(include_str!("cases/boxed_receiver.js"));
}

/// Species proxies observe ordered data definitions, sparse skips and one
/// final length write. Rejecting any write stops later effects.
#[test]
fn rejected_species_writes() {
    check(include_str!("cases/rejected_species_writes.js"));
}

/// Revocation during spreadability lookup permits a false override.
/// Undefined requires a fresh array check, and true requires a length read.
#[test]
fn revoked_during_spread_check() {
    check(include_str!("cases/revoked_during_spread_check.js"));
}

/// A primitive receiver is boxed before the spread check. The same
/// primitive in the argument list contributes its original value.
#[test]
fn spread_string_receiver_only() {
    check(include_str!("cases/spread_string_receiver_only.js"));
}
