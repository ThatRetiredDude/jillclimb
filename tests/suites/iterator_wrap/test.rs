//! Iterator record acquisition, forwarding and persistence through the VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"))
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(execute(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Read next exactly once before the intrinsic instance check. An
/// override of the public instance handler must have no effect.
#[test]
fn reuse_and_order() {
    check(include_str!("cases/reuse_and_order.js"));
}

/// Forward the exact result of the cached next or current return.
/// The original iterator receives no arguments. An absent return
/// produces a fresh result and does not disable future next calls.
#[test]
fn forwarding() {
    check(include_str!("cases/forwarding.js"));
}

/// Wrapper slots are unforgeable through JavaScript prototype changes.
/// Primitive or non-callable next methods fail only upon invocation.
#[test]
fn brands_and_errors() {
    check(include_str!("cases/brands_and_errors.js"));
}

/// Strings iterate by code point. Other primitives never consult their
/// prototypes, and a missing string iterator cannot yield a bare object.
#[test]
fn primitive_admission() {
    check(include_str!("cases/primitive_admission.js"));
}

/// Intercepted iterator and result fields must pass the original receiver
/// and honor the lookup order even after public Reflect methods change.
#[test]
fn intercepted_reads() {
    check(include_str!("cases/intercepted_reads.js"));
}

/// A throwing proxy close cannot mask a predicate exception. A revoked
/// proxy next read is a catchable guest error with no extra close.
#[test]
fn intercepted_failures() {
    check(include_str!("cases/intercepted_failures.js"));
}

/// Rebinding a public next property cannot change the captured closure.
/// Both encodings retain identity, closure state and a non-callable next.
#[test]
fn snapshots() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let first = execute(&realm, include_str!("cases/snapshots.js"));
        assert_eq!(first, Value::Number(1.0));
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut image.input(),
        ))
        .unwrap();
        for r in [&realm, &copy] {
            assert_eq!(
                execute(r, include_str!("cases/snapshots_2.js")),
                Value::Boolean(true)
            );
        }
    }
}
