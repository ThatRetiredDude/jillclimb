//! Native work registers and guest callbacks through the public interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// Sorting a copy and sorting in place preserve their separate identities.
/// The same verified code runs in fresh realms under both presets.
#[test]
fn isolated_sorts() {
    let source = String::from(include_str!("cases/isolated_sorts.js"));
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Guest comparators can invoke nested sorts without using native
/// recursion or losing the suspended outer register window.
#[test]
fn nested_comparators() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = include_str!("cases/nested_comparators.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Abrupt comparator completion leaves the original order intact,
/// propagates into guest catches and allows another sort.
#[test]
fn throw_and_retry() {
    let policy = Policy::default();
    let source = include_str!("cases/throw_and_retry.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(10.0));
}

/// Storage and guest-frame quotas terminate outside exception handling.
#[test]
fn work_limits() {
    for (resource, limit, source) in [
        (Resource::Frames, 2, include_str!("cases/work_limits.js")),
        (
            Resource::MemoryBytes,
            8 * 1024 * 1024,
            include_str!("cases/work_limits_2.js"),
        ),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        if matches!(resource, Resource::Fuel | Resource::MemoryBytes) {
            assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
            continue;
        }
        let result = run(realm.execute(&program));
        assert!(
            matches!(result,Err(ExecutionError::Fault(Fault::Exhausted(r))) if r==resource),
            "{result:?}"
        );
    }
}

/// A primitive `BigInt` has its exact decimal spelling for default
/// sorting and raises `TypeError` when returned by a numeric comparator.
#[test]
fn bigint_sorting() {
    let source = include_str!("cases/bigint_sorting.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Iterator collection caches next, reads value only for live results
/// and preserves identities across register-window growth and nested calls.
#[test]
fn collect_iterator() {
    let source = include_str!("cases/collect_iterator.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A failed step propagates its original exception without attempting
/// to close. A later collection starts with an empty register window.
#[test]
fn collect_after_throw() {
    let source = include_str!("cases/collect_after_throw.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}
