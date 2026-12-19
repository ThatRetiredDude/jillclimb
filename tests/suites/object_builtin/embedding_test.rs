//! Observable native Object operations in separate interpreter realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(sources: &[&str]) {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let program = run(compile(&Local, source, options, &policy))
                .unwrap_or_else(|error| panic!("{error:?} compiling {source}"));
            for runtime_policy in [&policy, &Policy::permissive()] {
                let realm = Realm::from_template(&Local, runtime_policy, &template);
                let value = run(realm.execute(&program))
                    .unwrap_or_else(|error| panic!("{error:?} in {source}"));
                assert_eq!(value, Value::Boolean(true), "{source}");
            }
        }
    }
}

/// Descriptor collection observes earlier values before later getters run.
/// Only the second phase may leave earlier writes after a rejection.
#[test]
fn definitions() {
    check(&[
        include_str!("embedding_cases/definitions.js"),
        include_str!("embedding_cases/definitions_2.js"),
        include_str!("embedding_cases/definitions_3.js"),
        include_str!("embedding_cases/definitions_4.js"),
        include_str!("embedding_cases/definitions_5.js"),
    ]);
}

/// A getter can perform a direct descriptor query on its own receiver while
/// entries are staged. Nested results keep aliases and never invoke the getter.
#[test]
fn nested_descriptors_during_entries() {
    check(&[include_str!(
        "embedding_cases/nested_descriptors_during_entries.js"
    )]);
}

/// Boxed strings merge virtual UTF-16 indices with ordinary own keys.
/// A setter-only entry contributes undefined without invoking the setter.
#[test]
fn string_wrapper_entries() {
    check(&[include_str!("embedding_cases/string_wrapper_entries.js")]);
}

/// Getter effects can change later descriptors during enumeration.
/// Assignment invokes inherited setters before collecting the next source.
#[test]
fn property_order() {
    check(&[
        include_str!("embedding_cases/property_order.js"),
        include_str!("embedding_cases/property_order_2.js"),
        include_str!("embedding_cases/property_order_3.js"),
    ]);
}

/// The order of nullish checks is observable. Primitive integer keys
/// use the retained formatter, while object keys invoke guest conversion.
#[test]
fn conversions() {
    check(&[
        include_str!("embedding_cases/conversions.js"),
        include_str!("embedding_cases/conversions_2.js"),
        include_str!("embedding_cases/conversions_3.js"),
    ]);
}

/// Numeric names remain visible to inherited traps, virtual string
/// properties and indexed accessor writes.
#[test]
fn numeric_names() {
    check(&[
        include_str!("embedding_cases/numeric_names.js"),
        include_str!("embedding_cases/numeric_names_2.js"),
        include_str!("embedding_cases/numeric_names_3.js"),
    ]);
}

/// Iterable consumers create own data properties, group by converted keys
/// and keep the first exception when iterator closing also throws.
#[test]
fn iterable_consumers() {
    check(&[
        include_str!("embedding_cases/iterable_consumers.js"),
        include_str!("embedding_cases/iterable_consumers_2.js"),
        include_str!("embedding_cases/iterable_consumers_3.js"),
    ]);
}

/// `AddEntriesFromIterable` closes only after obtaining an entry. A throwing
/// return getter cannot replace an error reading or converting that entry.
#[test]
fn from_entries_close_boundary() {
    check(&[include_str!(
        "embedding_cases/from_entries_close_boundary.js"
    )]);
}

/// Nested property lists use explicit guest frames and release in reverse
/// order. Their frame quota terminates outside the guest's catch handler.
#[test]
fn nested_getters() {
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let source = include_str!("embedding_cases/nested_getters.js");
            let policy = Policy::default();
            let mut quota = Policy::permissive();
            quota.set(Resource::Frames, Limit::Finite(8));
            for strict in [false, true] {
                let options = CompileOptions {
                    strict,
                    ..CompileOptions::default()
                };
                let program = run(compile(&Local, source, options, &policy)).unwrap();
                for runtime_policy in [&policy, &Policy::permissive()] {
                    let realm = Realm::new(&Local, runtime_policy);
                    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(64.0));
                }
                let limited = Realm::new(&Local, &quota);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Names and symbols use the trap's order without reading descriptors.
/// Entries test the current descriptor before each Get, even after deletion.
#[test]
fn intercepted_enumeration() {
    check(&[
        include_str!("embedding_cases/intercepted_enumeration.js"),
        include_str!("embedding_cases/intercepted_enumeration_2.js"),
    ]);
}

/// Duplicate detection follows list creation. Invalid element types and
/// omitted mandatory keys stop the operation before any value reads.
#[test]
fn intercepted_key_checks() {
    check(&[
        include_str!("embedding_cases/intercepted_key_checks.js"),
        include_str!("embedding_cases/intercepted_key_checks_2.js"),
        include_str!("embedding_cases/intercepted_key_checks_3.js"),
    ]);
}

/// Bulk definitions convert a live source list before touching the
/// destination. Later changes cannot retroactively edit converted fields.
#[test]
fn intercepted_definitions() {
    check(&[
        include_str!("embedding_cases/intercepted_definitions.js"),
        include_str!("embedding_cases/intercepted_definitions_2.js"),
        include_str!("embedding_cases/intercepted_definitions_3.js"),
    ]);
}

/// Seal does not request a live descriptor. Freeze reads it before
/// writing and never inherits fields for its internally generated update.
#[test]
fn intercepted_integrity() {
    check(&[
        include_str!("embedding_cases/intercepted_integrity.js"),
        include_str!("embedding_cases/intercepted_integrity_2.js"),
        include_str!("embedding_cases/intercepted_integrity_3.js"),
    ]);
}

/// Prototype traversal may revisit a stateful proxy. `GetV` preserves
/// a primitive receiver, while tags select the array fallback before Get.
#[test]
fn intercepted_prototypes() {
    check(&[
        include_str!("embedding_cases/intercepted_prototypes.js"),
        include_str!("embedding_cases/intercepted_prototypes_2.js"),
        include_str!("embedding_cases/intercepted_prototypes_3.js"),
    ]);
}

/// Only a legacy accessor lookup follows the proxy's prototype. It
/// retains the same key across both traps and stops at a null parent.
#[test]
fn inherited_accessor_key() {
    check(&[
        include_str!("embedding_cases/inherited_accessor_key.js"),
        include_str!("embedding_cases/inherited_accessor_key_2.js"),
    ]);
}

/// Reentrant key getters keep separate lists on guest frames. A lowered
/// frame limit remains terminal even inside a try statement.
#[test]
fn intercepted_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("embedding_cases/intercepted_stack.js");
            check(&[
                source,
                include_str!("embedding_cases/intercepted_stack_2.js"),
            ]);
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

/// A strict grouping callback receives `undefined` as `this` and two arguments.
/// Both consumers build their arrays with own data properties.
#[test]
fn grouping_bypasses_inherited_setters() {
    check(&[include_str!(
        "embedding_cases/grouping_bypasses_inherited_setters.js"
    )]);
}

/// A failed iterator step propagates directly. A failed entry read or
/// mapper closes the iterator and preserves the original exception.
#[test]
fn iterator_step_and_consumer_errors() {
    check(&[include_str!(
        "embedding_cases/iterator_step_and_consumer_errors.js"
    )]);
}
