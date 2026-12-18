//! Chaining and unwrapping through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn exercise(source: &str) {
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

/// Both constructors use the same immutable symbol property. Already
/// initialized formatters continue to use their own slots and bound function.
#[test]
fn chain() {
    exercise(include_str!("cases/chain.js"));
}

/// Only the original getter and resolved options unwrap. Range and parts
/// methods reject missing slots before invoking any coercion or accessor.
#[test]
fn strict_brands() {
    exercise(include_str!("cases/strict_brands.js"));
}

/// Proxy effects follow option conversion and ordinary instance checks.
/// Replacing public methods or adding a custom instance hook cannot skip them.
#[test]
fn intercepted() {
    exercise(include_str!("cases/intercepted.js"));
}

/// Restored aliases, fallback properties and bound functions retain
/// their identities, including when the global Intl binding is replaced.
#[test]
fn restore() {
    let policy = Policy::default();
    let before = run(compile(
        &Local,
        include_str!("cases/restore.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let after = run(compile(
        &Local,
        include_str!("cases/restore_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&before)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for current in [&realm, &restored] {
            assert_eq!(run(current.execute(&after)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Failed initialization precedes prototype checks. The fallback property
/// cannot bypass a rejecting, throwing or dishonest proxy.
#[test]
fn refused() {
    exercise(include_str!("cases/refused.js"));
}

/// Proxy re-entry stores each continuation in a guest frame. A frame
/// limit terminates the operation outside guest exception handlers.
#[test]
fn reentry() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = include_str!("cases/reentry.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(100));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
