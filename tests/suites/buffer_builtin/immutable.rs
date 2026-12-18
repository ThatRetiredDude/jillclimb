//! Proposed immutable buffer operations through public execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// The immutable methods use the intrinsic prototype, even when
/// ordinary species lookup would throw. Mutable copies are independent.
#[test]
fn immutable_methods() {
    check(include_str!("immutable_cases/immutable_methods.js"));
    check(include_str!("immutable_cases/immutable_methods_2.js"));
}

/// The immutable slice checks the original end against the current
/// length, including an empty interval. It never consults species.
#[test]
fn immutable_slice_bounds() {
    check(include_str!("immutable_cases/immutable_slice_bounds.js"));
    check(include_str!("immutable_cases/immutable_slice_bounds_2.js"));
}

/// Immutable transfers reject after index conversion. No immutable
/// species destination can accept a slice, including an empty one.
#[test]
fn immutable_transfer_order() {
    check(include_str!("immutable_cases/immutable_transfer_order.js"));
}

/// Writes to immutable aliases reject before coercion or options.
/// Atomic loads and codec encoders still observe the original bytes.
#[test]
fn immutable_view_writes() {
    check(include_str!("immutable_cases/immutable_view_writes.js"));
    check(include_str!("immutable_cases/immutable_view_writes_2.js"));
}

/// A queued reaction after restore sees the same immutable alias,
/// throws before writes and consumes the same budget as uninterrupted work.
#[test]
fn restored_aliases() {
    let policy = Policy::default();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("immutable_cases/restored_aliases.js"));
    let read = script(include_str!("immutable_cases/restored_aliases_2.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            run(live.execute(&setup)).unwrap();
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = live.snapshot(&mut left).unwrap();
            let b = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for resource in [Resource::Fuel, Resource::MemoryBytes, Resource::Jobs] {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}
