//! Error stack access and writes through the public execution interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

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
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// The inherited accessors retain their specified metadata. The getter
/// exposes no frames and never reads public error properties.
#[test]
fn getter_and_metadata() {
    check(include_str!("cases/getter_and_metadata.js"));
}

/// The getter checks the receiver's own brand without following a proxy.
/// Neither accessor accepts primitives and the setter never coerces values.
#[test]
fn receiver_and_argument_checks() {
    check(include_str!("cases/receiver_and_argument_checks.js"));
}

/// Assignment creates an ordinary own data property. Deleting it
/// restores access to the redacted trace even after public rebinding.
#[test]
fn shadowing() {
    check(include_str!("cases/shadowing.js"));
}

/// The setter ignores inherited blockers, invokes own setters and
/// propagates each abrupt completion independently of the caller's mode.
#[test]
fn own_setters_and_rejections() {
    check(include_str!("cases/own_setters_and_rejections.js"));
}

/// Copying the setter to its receiver can repeatedly invoke the same
/// setter. Only metered frames grow and exhaustion bypasses guest catch.
#[test]
fn recursive_assignment() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/recursive_assignment.js");
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(512));
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both encodings retain detached accessor identities, the redacted brand,
/// and an own override shared by aliases of the original error.
#[test]
fn snapshot_round_trip() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let setup = include_str!("cases/snapshot_round_trip_setup.js");
    let verify = include_str!("cases/snapshot_round_trip_verify.js");
    let first = run(compile(&Local, setup, options, &policy)).unwrap();
    let next = run(compile(&Local, verify, options, &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&next)).unwrap(), Value::Boolean(true));
        assert_eq!(run(restored.execute(&next)).unwrap(), Value::Boolean(true));
    }
}
