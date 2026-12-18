//! Exercise Iterator methods through the public compiler and interpreter.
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
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// The iterator constructor is abstract. Its original getter retains
/// the constructor even if the global binding is replaced.
#[test]
fn constructor() {
    check(include_str!("cases/constructor.js"));
}

/// The original proxy receives a single protected prototype read. Only
/// a primitive result needs a realm check after the trap revokes itself.
#[test]
fn constructor_realm_after_reentry() {
    check(include_str!("cases/constructor_realm_after_reentry.js"));
}

/// The constructor and tag setters bypass inherited descriptors, respect
/// existing own properties and reject changes to the iterator prototype.
#[test]
fn prototype_accessors() {
    check(include_str!("cases/prototype_accessors.js"));
}

/// Explicit disposal calls return once with the original receiver and
/// no arguments. A primitive result or absent method is allowed.
#[test]
fn disposal() {
    check(include_str!("cases/disposal.js"));
}

/// Value and index are the only two arguments to a predicate. Reductions
/// distinguish a missing initial value from an explicit undefined.
#[test]
fn callback_arguments() {
    check(include_str!("cases/callback_arguments.js"));
}

/// Consumer exceptions close once, retaining the original error. Errors
/// thrown by the iterator itself propagate without calling return.
#[test]
fn close_order() {
    check(include_str!("cases/close_order.js"));
}

/// Includes compares using `SameValueZero` and observes skipped values.
/// Bad skip arguments close the iterator before reading next.
#[test]
fn includes() {
    check(include_str!("cases/includes.js"));
}

/// Frame exhaustion in a callback remains terminal even with a guest
/// catch and an otherwise permissive policy.
#[test]
fn frame_quota() {
    let source = include_str!("cases/frame_quota.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

/// Deep predicate re-entry runs on VM frames with a small native stack.
#[test]
fn nested_predicate() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/nested_predicate.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both keys reach a Proxy through its own descriptor trap. Only the
/// first call defines an own property and later calls use strict Set.
#[test]
fn intercepted_prototype_setters() {
    check(include_str!("cases/intercepted_prototype_setters.js"));
}

/// Exhaustion before reduce finds an accumulator explains the missing
/// initial value. An explicit undefined supplies one without reading value.
#[test]
fn empty_reduction_reports_missing_initial_value() {
    check(include_str!(
        "cases/empty_reduction_reports_missing_initial_value.js"
    ));
}
