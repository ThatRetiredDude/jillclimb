//! Global URI transformations through the public embedding interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// The original integer formatter must survive changes to the public
/// prototype. An exotic conversion sees the string hint exactly once.
#[test]
fn integer_and_object_inputs() {
    let source = String::from(include_str!("globals_cases/integer_and_object_inputs.js"));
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

/// Reject invalid percent-encoded UTF-8 but preserve unescaped UTF-16.
/// The legacy operations round-trip unpaired surrogate code units.
#[test]
fn surrogate_handling() {
    let policy = Policy::default();
    let source = include_str!("globals_cases/surrogate_handling.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The nested integer formatter shares the caller's frame quota.
/// A guest handler cannot intercept exhaustion or reset the budget.
#[test]
fn metered_formatter() {
    let mut policy = Policy::permissive();
    let source = include_str!("globals_cases/metered_formatter.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Frames, Limit::Finite(2));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
    policy.set(Resource::Frames, Limit::Finite(3));
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Hexadecimal escapes retain each API's letter case and malformed-input
/// behavior, including the valid prefix written before a typed array throws.
#[test]
fn hexadecimal_code_units() {
    let source = include_str!("globals_cases/hexadecimal_code_units.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested URI calls and a caught error must retain the outer decoding mode.
/// Construction must fail before the proxy sees a conversion request.
#[test]
fn nested_uri_conversions() {
    let source = include_str!("globals_cases/nested_uri_conversions.js");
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
