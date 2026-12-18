//! Indexed reads and strict writes through the public sorting methods.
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
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Sort obtains the present values before writing or deleting any keys.
/// Replacing the global Reflect properties cannot redirect these operations.
#[test]
fn sparse_interception() {
    check(include_str!("public_cases/sparse_interception.js"));
}

/// Even a single element is read and written back without a comparison.
#[test]
fn single_element() {
    check(include_str!("public_cases/single_element.js"));
}

/// An inherited trap can install an own property before the next Get.
#[test]
fn fresh_original_receiver() {
    check(include_str!("public_cases/fresh_original_receiver.js"));
}

/// `toSorted` reads through holes without Has, writes or species lookup.
#[test]
fn dense_copy() {
    check(include_str!("public_cases/dense_copy.js"));
}

/// A rejected indexed write or abrupt deletion preserves earlier writes.
#[test]
fn rejected_mutation() {
    check(include_str!("public_cases/rejected_mutation.js"));
}

/// A comparator can make a previously absent typed index live.
/// Strict deletion then fails after the ordered writes.
#[test]
fn resized_receiver() {
    check(include_str!("public_cases/resized_receiver.js"));
}

/// Guest re-entry keeps each sort's work values in its original frame.
#[test]
fn nested_indexed_reads() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("public_cases/nested_indexed_reads.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}
