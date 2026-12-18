//! Test live typed array iteration through the public embedding API.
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
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Typed and borrowed methods share the iterator prototype. Neither
/// consults an own length getter or loses updates through an alias.
#[test]
fn borrowed_methods() {
    check(include_str!("cases/borrowed_methods.js"));
}

/// Live bounds can fail then recover without advancing; an iterator
/// that has finished stays finished even following buffer detachment.
#[test]
fn resize_and_detach() {
    check(include_str!("cases/resize_and_detach.js"));
}

/// An automatic-length view observes buffer growth until the first
/// exhausted read clears the iterated object.
#[test]
fn tracking_growth() {
    check(include_str!("cases/tracking_growth.js"));
}

/// A newly interned integer and an entry object survive publication
/// with the expected sign on a small native stack in both policies.
#[test]
fn integer_entries() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| check(include_str!("cases/integer_entries.js")))
        .unwrap()
        .join()
        .unwrap();
}
