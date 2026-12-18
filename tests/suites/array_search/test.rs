//! Array built-ins reached through compiled JavaScript.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Sparse searches call Has before Get. Dense searches never
/// consult Has, and an out-of-range at does neither.
#[test]
fn presence_and_order() {
    let setup = include_str!("cases/presence_and_order_setup.js");
    for operation in [
        include_str!("cases/presence_and_order.js"),
        include_str!("cases/presence_and_order_2.js"),
        include_str!("cases/presence_and_order_3.js"),
        include_str!("cases/presence_and_order_4.js"),
        include_str!("cases/presence_and_order_5.js"),
        include_str!("cases/presence_and_order_6.js"),
    ] {
        check(&format!("{setup}{operation}"));
    }
}

/// Each presence trap may change the subsequent lookup or throw.
/// A fresh Get must start at the original receiver.
#[test]
fn live_lookup() {
    for script in [
        include_str!("cases/live_lookup.js"),
        include_str!("cases/live_lookup_2.js"),
        include_str!("cases/live_lookup_3.js"),
        include_str!("cases/live_lookup_4.js"),
    ] {
        check(script);
    }
}

/// A getter exposing a primitive box can install an own property
/// which a later sparse lookup must observe through the same box.
#[test]
fn primitive_receiver() {
    for script in [
        include_str!("cases/primitive_receiver.js"),
        include_str!("cases/primitive_receiver_2.js"),
        include_str!("cases/primitive_receiver_3.js"),
    ] {
        check(script);
    }
}

/// Full-length array-like searches retain the exact property key at
/// the largest permitted index and stop at their first matching value.
#[test]
fn large_indices() {
    check(include_str!("cases/large_indices.js"));
}

/// A proxy hiding an element never receives a sparse Get. A dense
/// search gets the element and compares NaN by `SameValueZero`.
#[test]
fn observable_absence() {
    check(include_str!("cases/observable_absence.js"));
    check(include_str!("cases/observable_absence_2.js"));
}

/// A single explicit fuel limit halts a sparse search before
/// exhaustion becomes observable to a guest catch handler.
#[test]
fn bounded_search() {
    use jillclimb::{Limit, Resource};
    let source = include_str!("cases/bounded_search.js");
    let mut policy = Policy::permissive();
    let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Fuel, Limit::Finite(1_000_000));
    let short = run(compile(
        &Local,
        include_str!("cases/bounded_search_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&short)).unwrap(),
        Value::Number(-1.0)
    );
    assert!(jillclimb_host::poll(Realm::new(&Local, &policy).execute(&script)).is_pending());
}

/// Both directions honor the initial position and read nonenumerable
/// inherited getters live. A reverse search sees newly created earlier keys.
#[test]
fn sparse_array_searches() {
    use jillclimb::{Limit, Resource};

    let source = include_str!("cases/sparse_array_searches.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for mut policy in [policy, Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A bulk proof still charges the search for every position. Limit
/// exhaustion cannot be handled by a getter or the surrounding script.
#[test]
fn reverse_search_charges_for_every_hole() {
    use jillclimb::{Limit, Resource};

    let source = include_str!("cases/reverse_search_charges_for_every_hole.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for mut policy in [policy, Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        assert!(jillclimb_host::poll(Realm::new(&Local, &policy).execute(&program)).is_pending());
        policy.set(Resource::Fuel, Limit::Finite(3_000_000));
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Replacing a prototype while scanning in reverse exposes every
/// subsequent presence test, including a throwing trap.
#[test]
fn reverse_interception_after_gap() {
    check(include_str!("cases/reverse_interception_after_gap.js"));
}
