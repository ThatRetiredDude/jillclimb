//! The guest can observe or intercept each read and result definition.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};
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

/// A presence trap on a prototype can create a shadowing own property.
/// Each subsequent read begins on the receiver and retains its identity.
#[test]
fn live_inherited_presence() {
    check(include_str!("public_cases/live_inherited_presence.js"));
}

/// Searches read holes without testing presence. An accepted element
/// short-circuits even when its value is undefined.
#[test]
fn dense_short_circuit() {
    check(include_str!("public_cases/dense_short_circuit.js"));
}

/// Reverse reduction consumes the first present value when no initial
/// accumulator was supplied. A later trap's throw retains its identity.
#[test]
fn sparse_reverse_reduction() {
    check(include_str!("public_cases/sparse_reverse_reduction.js"));
}

/// A species can intercept definitions, mutate future inputs and return
/// false. Map retains source indices, while filter writes consecutive keys.
#[test]
fn intercepted_definitions() {
    check(include_str!("public_cases/intercepted_definitions.js"));
}

/// Integer-indexed species coerce each definition before the next read.
/// A typed receiver is also a valid generic array-like source.
#[test]
fn typed_indices() {
    check(include_str!("public_cases/typed_indices.js"));
}

/// Long gaps are inert only until the next live key on any prototype.
/// Recompute after a callback changes the prototype or its indexed properties.
#[test]
fn sparse_full_array_extent() {
    let source = include_str!("public_cases/sparse_full_array_extent.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for mut policy in [policy, Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1234.0));
    }
}

/// A proxy introduced after an inert span observes every subsequent
/// presence test. Its abrupt completion prevents further callbacks.
#[test]
fn intercepted_after_gap() {
    check(include_str!("public_cases/intercepted_after_gap.js"));
}

/// A reverse sparse fold takes its first live value as the omitted
/// accumulator and observes keys installed by later callbacks.
#[test]
fn reverse_sparse_fold() {
    check(include_str!("public_cases/reverse_sparse_fold.js"));
}
