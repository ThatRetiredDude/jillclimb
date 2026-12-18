//! Exercise keyed collections through compilation and public realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    run(realm.execute(&program)).unwrap_or_else(|error| panic!("cannot execute {source}: {error}"))
}

/// One program works across independent realms. Cursors see deleted
/// and reinserted keys in their new position, even in a later evaluation.
#[test]
fn isolated_cursors() {
    let policy = Policy::default();
    let init = String::from(include_str!("cases/isolated_cursors.js"));
    let code = run(compile(&Local, &init, CompileOptions::default(), &policy)).unwrap();
    drop(init);
    let first = Realm::new(&Local, &policy);
    let second = Realm::new(&Local, &policy);
    for realm in [&first, &second] {
        assert!(
            run(realm.execute(&code))
                .unwrap()
                .same_value(Value::Number(0.0))
        );
    }
    assert_eq!(
        eval(&first, include_str!("cases/isolated_cursors_2.js")),
        Value::Number(2.0)
    );
    assert_eq!(
        eval(&first, include_str!("cases/isolated_cursors_3.js")),
        Value::Number(1.0)
    );
    assert_eq!(
        eval(&second, include_str!("cases/isolated_cursors_3.js")),
        Value::Number(1.0)
    );
    assert_eq!(
        eval(&second, include_str!("cases/isolated_cursors_4.js")),
        Value::Number(4.0)
    );
    assert_eq!(
        eval(&first, include_str!("cases/isolated_cursors_5.js")),
        Value::Boolean(true)
    );
}

/// Iterators, intrinsic array constructors, map grouping and callback
/// mutation all use the same public execution loop.
#[test]
fn iterable_callbacks() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/iterable_callbacks.js");
    assert_eq!(eval(&realm, source), Value::Number(11.0));
}

/// Difference copies before calling keys. Union and symmetric difference
/// copy after reading next but before invoking it.
#[test]
fn set_copy_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/set_copy_order.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Membership callbacks see entries from a copy for difference.
/// Intersection instead visits newly appended entries and skips deletions.
#[test]
fn set_membership_mutation() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/set_membership_mutation.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Closing a nested keys iterator can mutate the receiver of a suspended
/// membership test. Difference keeps its copy and intersection visits live entries.
#[test]
fn nested_set_operations() {
    let source = include_str!("cases/nested_set_operations.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// `GetSetRecord` checks negativity after truncation. A size between -1
/// and 0 behaves as zero, while -1 triggers a `RangeError`.
#[test]
fn set_fractional_size() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/set_fractional_size.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Weak collections accept ordinary objects and local symbols, and
/// throw for registered symbols when inserting.
#[test]
fn weak_keys() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/weak_keys.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Guest callbacks recurse on metered guest frames. Enabling only the
/// frame quota makes exhaustion uncatchable even inside a callback.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/bounded_stack.js");
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let trusted = Realm::new(&Local, &policy);
            assert_eq!(
                run(trusted.execute(&program)).unwrap(),
                Value::Number(128.0)
            );
            policy.set(Resource::Frames, Limit::Finite(4));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The constructor captures the adder before opening the iterator, reads
/// each pair in order and preserves an adder throw over a close throw.
#[test]
fn constructor_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/constructor_effects.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Set predicates acquire and coerce all required methods in order. On a
/// short circuit, a primitive close result replaces the normal false.
#[test]
fn set_predicate_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/set_predicate_effects.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Targets are objects or non-registered symbols. Invalid constructors,
/// borrowed methods, tokens and held aliases fail with `TypeError`.
#[test]
fn weak_identities_and_invalid_arguments() {
    let source = include_str!("cases/weak_identities_and_invalid_arguments.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Unregistration removes all matches in this registry. A subsequent
/// registration with the same token belongs to a new group.
#[test]
fn reused_finalization_token_and_distinct_registries() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/reused_finalization_token_and_distinct_registries.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

fn check_intercepted(source: &str) {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Entry reads preserve the receiver across a proxy prototype. Both reads
/// precede key conversion, even if the public Reflect method was replaced.
#[test]
fn inherited_entry() {
    check_intercepted(include_str!("cases/inherited_entry.js"));
}

/// A throw from either indexed entry read closes the iterator once.
/// A second throw during close cannot replace the original reason.
#[test]
fn abrupt_entry() {
    check_intercepted(include_str!("cases/abrupt_entry.js"));
}

/// The prototype trap sees the new collection when retrieving its adder.
/// Replacing the adder during iterator acquisition cannot affect insertion.
#[test]
fn inherited_adder() {
    check_intercepted(include_str!("cases/inherited_adder.js"));
}

/// Weak constructors validate their argument before reading the prototype.
/// With a valid argument the prototype trap runs once and its throw escapes.
#[test]
fn weak_constructor_order() {
    check_intercepted(include_str!("cases/weak_constructor_order.js"));
}

/// An object prototype survives revocation during the trap. Primitive
/// results require a live constructor realm, including for weak targets.
#[test]
fn prototype_revocation() {
    check_intercepted(include_str!("cases/prototype_revocation.js"));
}

/// A set-like operand can intercept all three lookups. Size conversion
/// precedes method reads, including when the size shortcut applies.
#[test]
fn set_record_order() {
    check_intercepted(include_str!("cases/set_record_order.js"));
}

/// Integer-indexed entry reads take a fresh view after the first getter.
/// Invalid indices hide inherited properties and negative zero is kept.
#[test]
fn typed_entries() {
    check_intercepted(include_str!("cases/typed_entries.js"));
}

/// On an empty iterator, `Map.groupBy` creates an intrinsic map without
/// reading the receiver, the finished value or the iterator's return method.
#[test]
fn empty_group_ignores_species() {
    check_intercepted(include_str!("cases/empty_group_ignores_species.js"));
}

/// A stored undefined value is a hit but still requires a callable callback.
/// An insertion during a miss is overwritten at the same canonical key.
#[test]
fn computed_insertion_rechecks_key() {
    check_intercepted(include_str!("cases/computed_insertion_rechecks_key.js"));
}

/// Constructors propagate the original prototype lookup error. Collection
/// constructors also reject failed or non-callable adders before iteration.
#[test]
fn abrupt_constructor_lookup() {
    check_intercepted(include_str!("cases/abrupt_constructor_lookup.js"));
}

/// Size coercion must complete before either method is obtained, even
/// for an empty receiver whose subset predicate needs no membership calls.
#[test]
fn abrupt_set_size() {
    check_intercepted(include_str!("cases/abrupt_set_size.js"));
}

/// Proxy callbacks can construct nested collections on a small native
/// stack. Guest handlers cannot intercept the configured frame limit.
#[test]
fn nested_proxy_entries() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_proxy_entries.js");
            let defaults = Policy::default();
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &defaults,
            ))
            .unwrap();
            for mut policy in [defaults, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(80.0));
                policy.set(Resource::Frames, Limit::Finite(25));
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

/// A computed insertion updates a callback-created entry in place.
/// Deleting it before return instead appends a new entry after its neighbor.
#[test]
fn computed_insertion_order() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("cases/computed_insertion_order.js")),
        Value::Boolean(true)
    );
}

/// Constructors and borrowed methods create fresh intrinsic errors with
/// own messages, without consulting public constructors or rejected inputs.
#[test]
fn collection_diagnostics_use_intrinsics() {
    check_intercepted(include_str!(
        "cases/collection_diagnostics_use_intrinsics.js"
    ));
}

/// Reject the receiver, weak key and callback in that order, even on
/// a hit. A revoked callable throws only if a missing key demands a call.
#[test]
fn computed_insertion_validation_order() {
    check_intercepted(include_str!("cases/computed_insertion_validation_order.js"));
}
