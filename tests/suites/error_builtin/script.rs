//! Native errors and conversion effects through the embedding interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Calling a native constructor preserves its original prototype and cause
/// after guest code replaces the global constructor.
#[test]
fn captured_constructor() {
    check(include_str!("script_cases/captured_constructor.js"));
}

/// The generic formatter reads name, converts it, then reads message.
/// Abrupt completion from the second getter carries its thrown identity.
#[test]
fn getter_order() {
    check(include_str!("script_cases/getter_order.js"));
}

/// The provided new target controls the prototype. A cause inherited
/// through a getter remains an own property even when it is undefined.
#[test]
fn custom_new_target() {
    check(include_str!("script_cases/custom_new_target.js"));
}

/// Both suppressed values retain aliases. The third argument supplies
/// the message and the fourth is ignored without probing for a cause.
#[test]
fn suppressed_values() {
    check(include_str!("script_cases/suppressed_values.js"));
}

/// Converting raw integers uses the intrinsic decimal formatter. The
/// execution never reads the guest-writable prototype method.
#[test]
fn integer_formatting() {
    check(include_str!("script_cases/integer_formatting.js"));
}

/// Error construction checks presence before reading the cause again. An
/// inherited has trap can install an own property or suppress the read.
#[test]
fn error_cause_traps() {
    check(include_str!("script_cases/error_cause_traps.js"));
}

/// A prototype trap can revoke the new target. Only a non-object result
/// needs the constructor realm fallback, which must then throw.
#[test]
fn revoked_new_target() {
    check(include_str!("script_cases/revoked_new_target.js"));
}

/// A proxy has no Error brand. Generic string conversion keeps the
/// original receiver and preserves exceptions across ordered trap calls.
#[test]
fn error_proxy_receiver() {
    check(include_str!("script_cases/error_proxy_receiver.js"));
}

/// Exceptions in either cause phase prevent iterator acquisition.
#[test]
fn cause_failures() {
    check(include_str!("script_cases/cause_failures.js"));
}

/// Nested cause traps run on guest frames. Exhausting a re-enabled
/// frame limit bypasses the guest catch even under the permissive policy.
#[test]
fn nested_cause_traps() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("script_cases/nested_cause_traps.js");
            check(source);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(32));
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
