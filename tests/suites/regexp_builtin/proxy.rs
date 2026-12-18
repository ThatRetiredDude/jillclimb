//! Observable interception during regular expression construction and use.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(script: &str) {
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// The plain call can return the argument unchanged. Construction reads
/// source and flags before prototype lookup and both string conversions.
#[test]
fn construction() {
    check(include_str!("proxy_cases/construction.js"));
}

/// A primitive prototype triggers `GetFunctionRealm`, which observes a
/// revocation. A valid returned prototype bypasses that fallback.
#[test]
fn revoke_during_prototype_lookup() {
    check(include_str!(
        "proxy_cases/revoke_during_prototype_lookup.js"
    ));
}

/// Each boolean lookup keeps its initial receiver, checks the live
/// prototype and observes only properties reached before a guest throw.
#[test]
fn flags_order() {
    check(include_str!("proxy_cases/flags_order.js"));
}

/// Conversion of source precedes reading flags, including on proxies.
#[test]
fn display_order() {
    check(include_str!("proxy_cases/display_order.js"));
}

/// Intrinsic exec rejects an unbranded proxy before input conversion.
/// Test coerces first, reads the override and preserves its receiver.
#[test]
fn executable_hook() {
    check(include_str!("proxy_cases/executable_hook.js"));
}

/// Test stringifies primitive input before getting a custom exec. A
/// symbol must throw without reading the property or invoking its hook.
#[test]
fn primitive_input_precedes_exec_lookup() {
    check(include_str!(
        "proxy_cases/primitive_input_precedes_exec_lookup.js"
    ));
}

/// A nested trap can invoke the same test again. Every call uses a guest
/// frame and respects the frame quota even on a small native stack.
#[test]
fn nested_test() {
    let source = include_str!("proxy_cases/nested_test.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(32));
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

/// Trap-free forwarding preserves the receiver. Revocation stops a flags
/// read even after an earlier getter returned successfully.
#[test]
fn flags_forwarding_and_revocation() {
    check(include_str!(
        "proxy_cases/flags_forwarding_and_revocation.js"
    ));
}

/// Borrowed accessors keep their brand check under different property names.
/// An incompatible source aborts before reading flags.
#[test]
fn aliased_getter_observes_the_original_receiver() {
    check(include_str!(
        "proxy_cases/aliased_getter_observes_the_original_receiver.js"
    ));
}

/// A non-callable exec override falls back without reading its properties.
/// Even a non-global matcher converts `lastIndex` and propagates type errors.
#[test]
fn fallback_still_converts_the_index() {
    check(include_str!(
        "proxy_cases/fallback_still_converts_the_index.js"
    ));
}
