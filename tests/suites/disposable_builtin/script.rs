//! Public disposable stack effects and guest re-entry.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Registration captures the original method. Calls preserve receivers,
/// argument count and reverse order, including lexical cleanup.
#[test]
fn capture() {
    check(include_str!("script_cases/capture.js"));
}

/// Each throw suppresses the preceding one through the original
/// intrinsic, including a thrown undefined. No action runs twice.
#[test]
fn suppressed() {
    check(include_str!("script_cases/suppressed.js"));
}

/// The getter runs after use captures the list. A move inside the getter
/// transfers that same list, including the pending registration.
#[test]
fn reentrant_move() {
    check(include_str!("script_cases/reentrant_move.js"));
    check(include_str!("script_cases/reentrant_move_2.js"));
}

/// Wrong brands fail before observing arguments. A disposed receiver
/// throws a `ReferenceError` before checking callback callability.
#[test]
fn brands() {
    check(include_str!("script_cases/brands.js"));
}

/// Async registration falls back only on a nullish method. It propagates
/// getter throws and rejects non-callables without reading the sync symbol.
#[test]
fn async_lookup() {
    check(include_str!("script_cases/async_lookup.js"));
}

/// Construction uses the new target. Move creates a fresh intrinsic
/// instance without reading the source object's constructor.
#[test]
fn prototype() {
    check(include_str!("script_cases/prototype.js"));
}

/// Nested disposal uses guest frames on a small native stack. Re-enabling
/// a frame quota aborts outside JavaScript catch handling.
#[test]
fn nested_cleanup() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("script_cases/nested_cleanup.js");
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
                Value::Number(1.0)
            );
            policy.set(Resource::Frames, Limit::Finite(12));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
