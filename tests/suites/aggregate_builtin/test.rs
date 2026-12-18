//! Iterator, option and lifetime observables of `AggregateError`.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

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

/// Prototype, message, inherited cause and iteration are observable
/// in order. Each original method and getter has its required receiver.
#[test]
fn ordered_construction() {
    check(include_str!("cases/ordered_construction.js"));
}

/// A failed `IteratorStepValue` propagates the original exception without
/// calling return. A subsequent empty aggregate has no prior entries.
#[test]
fn iterator_throw() {
    check(include_str!("cases/iterator_throw.js"));
}

/// Abrupt iterator calls and result getters bypass even the lookup of
/// a close method and preserve the original thrown object.
#[test]
fn failed_steps_do_not_read_return() {
    check(include_str!("cases/failed_steps_do_not_read_return.js"));
}

/// Invalid inputs and a throwing inherited cause prevent iteration.
/// Missing and present-but-undefined causes remain distinguishable.
#[test]
fn early_errors() {
    check(include_str!("cases/early_errors.js"));
}

/// The copied list and alias graph survive two different snapshot
/// formats even when the global constructor is no longer accessible.
#[test]
fn restored_aggregate() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        include_str!("cases/restored_aggregate.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        include_str!("cases/restored_aggregate_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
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
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Nested aggregates use guest frames on a bounded native stack.
/// Re-enabling the frame quota terminates execution outside guest catch.
#[test]
fn nested_frames() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let program = run(compile(
                &Local,
                include_str!("cases/nested_frames.js"),
                CompileOptions::default(),
                &policy,
            ))
            .unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(30));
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
