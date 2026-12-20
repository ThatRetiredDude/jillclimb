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

/// Only the final guest unwind survives catch and native callback dispatch.
#[test]
fn exception_frames() {
    use jillclimb::{ExceptionTrace, Goal, GuestFrame};

    let source = include_str!("cases/trace.js");
    let policy = Policy::default();
    let mut frames: [GuestFrame; 3] = Default::default();
    let mut names = [0; 32];
    let mut trace = ExceptionTrace::new(&mut frames, &mut names);
    for goal in [Goal::Script, Goal::Module] {
        let options = CompileOptions { goal, strict: true };
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute_with_trace(&program, &mut trace)),
            Err(ExecutionError::Exception(thrown)) if thrown.object().is_some()
        ));
        assert!(!trace.truncated());
        let mut iter = trace.frames();
        for expected in ["parseRow", "readRows"] {
            let (frame, name) = iter.next().unwrap();
            assert_eq!(String::from_utf16(name.unwrap()).unwrap(), expected);
            assert!(!frame.name_truncated);
            let span = frame.source.clone().unwrap();
            assert!(
                source[span.start as usize..span.end as usize]
                    .starts_with(&format!("function {expected}("))
            );
        }
        let (top, name) = iter.next().unwrap();
        assert!(top.function.is_none() && top.source.is_none() && name.is_none());
        assert_eq!(iter.len(), 0);
    }
}

/// Native continuations must attribute a deferred throw to the original
/// callback even if iterator cleanup throws the very same primitive.
#[test]
fn deferred_native_unwind() {
    use jillclimb::{ExceptionTrace, Goal, GuestFrame};

    let policy = Policy::permissive();
    let mut frames: [GuestFrame; 3] = Default::default();
    let mut names = [0; 16];
    let mut trace = ExceptionTrace::new(&mut frames, &mut names);
    for goal in [Goal::Script, Goal::Module] {
        for mode in [
            "absent",
            "success",
            "different",
            "same",
            "getter",
            "function",
            "visit",
            "group",
            "normal",
        ] {
            let source = include_str!("cases/native_unwind.js.in").replace("MODE", mode);
            let options = CompileOptions { goal, strict: true };
            let program = run(compile(&Local, &source, options, &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute_with_trace(&program, &mut trace)),
                Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Number(7.0)
            ));
            let captured: Vec<_> = trace
                .frames()
                .map(|(_, name)| name.map(String::from_utf16_lossy))
                .collect();
            // Normal close has no pending throw. Its cleanup error wins.
            let origin = if mode == "normal" {
                "cleanup"
            } else {
                "parseRow"
            };
            assert_eq!(
                captured,
                [Some(origin.into()), Some("readRows".into()), None],
                "{goal:?} mode {mode}"
            );
            assert!(!trace.truncated());
        }
    }
}
