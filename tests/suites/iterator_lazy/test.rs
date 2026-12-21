//! Iterator helper effects, re-entry and persistence at yield boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"))
}

fn execute(realm: &Realm<'_, Local>, source: &str) {
    let code = program(source);
    let value = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{source}");
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        execute(&Realm::new(&Local, &policy), source);
    }
}

fn exhausted(realm: &Realm<'_, Local>, source: &str, resource: Resource) {
    let code = program(source);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(limit))) if limit == resource
    ));
}

/// Mapping and filtering are lazy, with separate indices. Captures
/// ignore later replacement of next, and callbacks receive no receiver.
#[test]
fn chaining() {
    check(include_str!("cases/chaining.js"));
}

/// Skip without accessing value. Coerce take/drop limits once before
/// the next getter. A limit of zero closes only when first advanced.
#[test]
fn limits() {
    check(include_str!("cases/limits.js"));
}

/// Validation and conversion errors close before next. Rejection of a
/// primitive receiver takes precedence over any limit conversion.
#[test]
fn invalid() {
    check(include_str!("cases/invalid.js"));
}

/// Returning before the first yield completes the helper before close.
/// Later returns and callbacks reject both recursive helper methods.
#[test]
fn states() {
    check(include_str!("cases/states.js"));
}

/// Source errors complete without close. Callback and inner errors
/// close only the outer source and preserve the initial exception.
#[test]
fn abrupt() {
    check(include_str!("cases/abrupt.js"));
}

/// Reject primitive mapper results without exposing them, even if closing throws.
#[test]
fn rejected_result() {
    check(include_str!("cases/rejected_result.js"));
}

/// Neither a rejected iterator nor its rejected next result enters the message.
#[test]
fn rejected_step() {
    check(include_str!("cases/rejected_step.js"));
}

/// Builtin iterator acquisition and option checks also keep rejected values private.
#[test]
fn rejected_protocol() {
    check(include_str!("cases/rejected_protocol.js"));
}

/// A suspended inner closes first, then the outer even if both throw.
/// No return is looked up on finished or empty inner iterators.
#[test]
fn flattening() {
    check(include_str!("cases/flattening.js"));
}

/// Iterating empty results under a finite heap limit must leave enough
/// fuel for every callback and for observing completion again.
#[test]
fn flattening_with_limited_heap() {
    let code = program(include_str!("cases/flattening_with_limited_heap.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(4 * 1024 * 1024));
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Flattened proxy methods retain the original receiver. Capture each
/// inner next exactly once and never close an exhausted inner.
#[test]
fn inner_capture() {
    check(include_str!("cases/inner_capture.js"));
}

/// Joint and unary helpers share next and return without accepting
/// forged receivers. Closing a live row closes the nested sources.
#[test]
fn joint_helpers() {
    check(include_str!("cases/joint_helpers.js"));
}

/// Aliases, subsequent callbacks and a later-created inner record
/// behave identically after restore through either host encoding.
#[test]
fn snapshots() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, include_str!("cases/snapshots.js"));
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
            execute(r, include_str!("cases/snapshots_2.js"));
        }
    }
}

/// A suspended flatMap holds two live generators with independent
/// frames. Both codecs preserve cached methods, aliases and close order.
#[test]
fn parked_generators() {
    let start = include_str!("cases/parked_generators_start.js");
    let finish = include_str!("cases/parked_generators_finish.js");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            execute(&realm, start);
            let mut image = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut image).unwrap();
            let copy = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            for instance in [&realm, &copy] {
                execute(instance, finish);
            }
        }
    }
}

/// Nested helpers consume metered guest frames, even under an otherwise
/// permissive policy. Guest catch cannot intercept exhaustion.
#[test]
fn guest_frames() {
    let source = include_str!("cases/guest_frames.js");
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    exhausted(&realm, source, Resource::Frames);
}
