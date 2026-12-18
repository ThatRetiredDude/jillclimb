//! Intercepted Temporal fields, options and constructor prototypes.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile};
use jillclimb_host::{Local, run};
use jillclimb_temporal_test::check;

/// A proxy can supply absent keys from an inherited trap. Get preserves
/// the bag receiver and completes coercion before the next property.
#[test]
fn inherited_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/inherited_reads.js"));
    check(&realm, include_str!("cases/inherited_reads_2.js"));
}

/// Proxy invariant failures and revocation interrupt the field sequence.
/// A proxy around a Temporal object does not inherit its private slots.
#[test]
fn abrupt_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/abrupt_reads.js"),
        include_str!("cases/abrupt_reads_2.js"),
        include_str!("cases/abrupt_reads_3.js"),
        include_str!("cases/abrupt_reads_4.js"),
    ] {
        check(&realm, script);
    }
}

/// Derived prototype lookup occurs only after argument validation.
/// A fallback through a newly revoked proxy must throw.
#[test]
fn constructor_prototypes() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/constructor_prototypes.js"),
        include_str!("cases/constructor_prototypes_2.js"),
        include_str!("cases/constructor_prototypes_3.js"),
        include_str!("cases/constructor_prototypes_4.js"),
        include_str!("cases/constructor_prototypes_5.js"),
    ] {
        check(&realm, script);
    }
}

/// Conversion hooks are also intercepted. Each sees the original
/// receiver and the hint for its particular field.
#[test]
fn proxied_conversion() {
    check(
        &Realm::new(&Local, &Policy::default()),
        include_str!("cases/proxied_conversion.js"),
    );
}

/// Nested traps use independent guest frames, even with quotas disabled.
/// Exhaustion on the same path bypasses JavaScript catch clauses.
#[test]
fn nested_traps() {
    let script = include_str!("cases/nested_traps.js");
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(8));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
