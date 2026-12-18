//! Guest iteration through intercepted objects and their prototypes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(sources: &[&str]) {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let program = run(compile(&Local, source, options, &policy)).unwrap();
            for limits in [&policy, &Policy::permissive()] {
                let realm = Realm::new(&Local, limits);
                let result = run(realm.execute(&program))
                    .unwrap_or_else(|err| panic!("{err:?} for {source}"));
                assert_eq!(result, Value::Boolean(true), "{source}");
            }
        }
    }
}

/// A prior hidden key shadows prototypes. An absent key does not.
/// No getter or overwritten public method participates in this traversal.
#[test]
fn shadowed_keys() {
    check(&[
        include_str!("embedding_cases/shadowed_keys.js"),
        include_str!("embedding_cases/shadowed_keys_2.js"),
        include_str!("embedding_cases/shadowed_keys_3.js"),
    ]);
}

/// Each live descriptor is read once it becomes a candidate. A change
/// by the loop body can delete a candidate or replace a later prototype.
#[test]
fn mutation() {
    check(&[
        include_str!("embedding_cases/mutation.js"),
        include_str!("embedding_cases/mutation_2.js"),
    ]);
}

/// Integer indices precede named properties. Shrinking or detaching
/// the buffer can invalidate a pending key before its descriptor is read.
#[test]
fn integer_indices() {
    check(&[
        include_str!("embedding_cases/integer_indices.js"),
        include_str!("embedding_cases/integer_indices_2.js"),
        include_str!("embedding_cases/integer_indices_3.js"),
        include_str!("embedding_cases/integer_indices_4.js"),
    ]);
}

/// Proxy validation, revocation and arbitrary throws propagate out of
/// the loop. A new iteration in the same realm is unaffected.
#[test]
fn failed_traps() {
    check(&[
        include_str!("embedding_cases/failed_traps.js"),
        include_str!("embedding_cases/failed_traps_2.js"),
    ]);
}

/// Each nested descriptor call owns a separate shadow list. Exhausting
/// the frame limit remains terminal inside the guest's catch handler.
#[test]
fn nested_iteration() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("embedding_cases/nested_iteration.js");
            check(&[source]);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(8));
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
