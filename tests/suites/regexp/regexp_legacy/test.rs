//! Observe the realm-local static `RegExp` accessors through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Every accessor is configurable and non-enumerable. Deleting exposed
/// aliases and replacing the global binding leave retained getters usable.
#[test]
fn initial_descriptors() {
    check(include_str!("cases/initial_descriptors.js"));
}

/// Only the original constructor may read or write the private state.
/// Receiver checks precede conversion, including on inherited setters.
#[test]
fn original_constructor_required() {
    check(include_str!("cases/original_constructor_required.js"));
}

/// Setter conversion may suspend, re-enter or throw. A failed outer
/// conversion retains the effects of the successful inner assignment.
#[test]
fn nested_input_conversion() {
    check(include_str!("cases/nested_input_conversion.js"));
}

/// Recursive guest conversions use explicit frames. Exhaustion stays
/// outside guest catch even when every other quota is disabled.
#[test]
fn recursive_input_conversion() {
    let source = include_str!("cases/recursive_input_conversion.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(16));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&code)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// All aliases project the original subject in UTF-16 code units. The
/// last group can fall past the ninth capture or outside the whole match.
#[test]
fn aliases_and_capture_spans() {
    check(include_str!("cases/aliases_and_capture_spans.js"));
}

/// A successful subclass match invalidates the private slots. Mutation,
/// recompilation and input assignment cannot turn the feature back on.
#[test]
fn disabled_history() {
    check(include_str!("cases/disabled_history.js"));
}

/// A conversion can update the match before returning or throwing. A
/// successful outer setter replaces only the input.
#[test]
fn input_assignment_keeps_nested_match() {
    check(include_str!("cases/input_assignment_keeps_nested_match.js"));
}
