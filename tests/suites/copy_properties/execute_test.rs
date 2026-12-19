//! Object spread and rest observed through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// Source getters run once in key order and may trigger nested copies.
/// Later values reflect their effects, while new properties remain absent.
#[test]
fn getter_order_and_fresh_targets() {
    let policy = Policy::default();
    for source in [
        include_str!("execute_cases/getter_order_and_fresh_targets.js"),
        include_str!("execute_cases/getter_order_and_fresh_targets_2.js"),
        include_str!("execute_cases/getter_order_and_fresh_targets_3.js"),
        include_str!("execute_cases/getter_order_and_fresh_targets_4.raw.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e:?}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Computed keys, including symbols, occupy the exclusion window in binding
/// and assignment patterns. No member of that window may leak into the rest.
#[test]
fn excluded_keys() {
    let policy = Policy::default();
    let source = include_str!("execute_cases/excluded_keys.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested getters need one native continuation and one guest frame each.
/// The same program exceeds the default and fits exactly 1043 frames on a
/// 128 KiB native stack. Guest catch clauses cannot intercept the limit.
#[test]
fn nested_spread_is_bounded() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("execute_cases/nested_spread_is_bounded.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            for limit in [Limit::Unlimited, Limit::Finite(1043)] {
                policy.set(Resource::Frames, limit);
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(520.0));
            }
            policy.set(Resource::Frames, Limit::Finite(1042));
            for strict in [Policy::default(), policy] {
                let realm = Realm::new(&Local, &strict);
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

/// A nested copy in a descriptor trap must preserve the outer exclusions.
/// A later assignment throw leaves earlier writes visible and releases its keys.
#[test]
fn nested_traps_and_partial_assignment() {
    let source = include_str!("execute_cases/nested_traps_and_partial_assignment.js");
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

/// A write can call the guest twice on the same key. A throw or refused
/// proxy write preserves earlier effects and allows a fresh copy.
#[test]
fn strict_writes_after_suspended_length_conversion() {
    let source = include_str!("execute_cases/strict_writes_after_suspended_length_conversion.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}
