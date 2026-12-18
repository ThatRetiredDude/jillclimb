//! Observable edits and intrinsic copies through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Copying reads through holes in the specified order. With skips
/// the replacement index. Neither operation consults the constructor.
#[test]
fn copies() {
    for source in [
        include_str!("cases/copies.js"),
        include_str!("cases/copies_2.js"),
        include_str!("cases/copies_3.js"),
        include_str!("cases/copies_4.js"),
        include_str!("cases/copies_5.js"),
    ] {
        check(source);
    }
}

/// Mutations retain holes, respect overlapping ranges and stop at the
/// first refused write, preserving effects of earlier successful writes.
#[test]
fn mutations() {
    for source in [
        include_str!("cases/mutations.js"),
        include_str!("cases/mutations_2.js"),
        include_str!("cases/mutations_3.js"),
        include_str!("cases/mutations_4.js"),
        include_str!("cases/mutations_5.js"),
    ] {
        check(source);
    }
}

/// Proxy effects expose the order and direction of each sparse read,
/// deletion and write. Dense copies never test for presence.
#[test]
fn trapped_indices() {
    let setup = include_str!("cases/trapped_indices_setup.js");
    for operation in [
        include_str!("cases/trapped_indices.js"),
        include_str!("cases/trapped_indices_2.js"),
        include_str!("cases/trapped_indices_3.js"),
        include_str!("cases/trapped_indices_4.js"),
        include_str!("cases/trapped_indices_5.js"),
        include_str!("cases/trapped_indices_6.js"),
    ] {
        check(&format!("{setup}{operation}"));
    }
}

/// Earlier setters and delete traps can reject or throw. No later
/// action may run after either failure.
#[test]
fn abrupt_traps() {
    for source in [
        include_str!("cases/abrupt_traps.js"),
        include_str!("cases/abrupt_traps_2.js"),
        include_str!("cases/abrupt_traps_3.js"),
    ] {
        check(source);
    }
}

/// Nested calls preserve their own register windows and continuations.
/// Frame exhaustion during either operation escapes guest handlers.
#[test]
fn nested_edits() {
    use jillclimb::{ExecutionError, Fault, Limit, Resource};
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for source in [
                include_str!("cases/nested_edits.js"),
                include_str!("cases/nested_edits_2.js"),
            ] {
                let program = run(compile(
                    &Local,
                    source,
                    CompileOptions::default(),
                    &Policy::default(),
                ))
                .unwrap();
                let mut policy = Policy::permissive();
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(20));
                let realm = Realm::new(&Local, &policy);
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

/// Dense copies call the getter even when a Has trap would report
/// absence. An exception from that getter must leave the operation.
#[test]
fn dense_getter_throws_on_apparent_hole() {
    check(include_str!(
        "cases/dense_getter_throws_on_apparent_hole.js"
    ));
}

/// Primitive string failures follow the argument conversions. No-op
/// mutations on primitive strings return real String objects.
#[test]
fn immutable_bounds() {
    check(include_str!("cases/immutable_bounds.js"));
}
