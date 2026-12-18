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

/// Missing arguments and explicit undefined delete different counts.
/// Removed properties preserve holes while `toSpliced` produces own entries.
#[test]
fn argument_presence_and_holes() {
    check(include_str!("cases/argument_presence_and_holes.js"));
}

/// Coerce start and count before the first read. The copying method
/// ignores species and never reads the excluded indices.
#[test]
fn copy_effect_order() {
    check(include_str!("cases/copy_effect_order.js"));
}

/// A species constructor may return the original array. Setting the
/// deleted range's length then removes indices before the tail is read.
#[test]
fn aliased_result() {
    check(include_str!("cases/aliased_result.js"));
}

/// Shrinking an array-like receiver resolves an inherited getter before
/// each destination write and respects changes made by the setter.
#[test]
fn generic_live_move() {
    check(include_str!("cases/generic_live_move.js"));
}

/// A removed result's length setter precedes a rightward move, even
/// when the moved range and its destinations do not overlap.
#[test]
fn insertion_order() {
    check(include_str!("cases/insertion_order.js"));
}

/// Failure to delete a property keeps earlier writes. Length overflow
/// precedes indexed reads, with distinct safe-integer and array errors.
#[test]
fn abrupt_limits() {
    check(include_str!("cases/abrupt_limits.js"));
}

/// A length getter can expose a primitive wrapper. Later indexed
/// reads and its length setter must use that same object.
#[test]
fn boxed_receiver() {
    check(include_str!("cases/boxed_receiver.js"));
}
