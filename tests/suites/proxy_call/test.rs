//! Proxy call and construct tests through the public compiler and runtime.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|error| panic!("cannot execute {source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// An apply trap receives the handler as this, the argument receiver as
/// supplied, and a fresh array with own elements despite inherited setters.
#[test]
fn apply() {
    check(include_str!("cases/apply.js"));
}

/// An inherited getter can revoke the current call while returning a
/// usable trap. The next invocation must fail without consulting it again.
#[test]
fn revoke_during_lookup() {
    check(include_str!("cases/revoke_during_lookup.js"));
}

/// Construction receives the actual new target and requires an object
/// result. An absent trap passes the alternate target on to the constructor.
#[test]
fn construct() {
    check(include_str!("cases/construct.js"));
}

/// Callability and constructability come from the target. Invalid
/// targets fail before accessing the argument list or a trap getter.
#[test]
fn eligibility() {
    check(include_str!("cases/eligibility.js"));
}

/// Guest exceptions from lookup and invocation retain their identity.
/// A non-callable trap is a catchable `TypeError`. A null trap forwards.
#[test]
fn completion() {
    check(include_str!("cases/completion.js"));
}

/// Every proxy uses a guest frame. The exact frame boundary succeeds
/// on a 128 KiB native stack and exhaustion bypasses guest catch.
#[test]
fn metered_frames() {
    let source = include_str!("cases/metered_frames.js");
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
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(258));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
            policy.set(Resource::Frames, Limit::Finite(257));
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

/// Binding snapshots the prototype first. The own length descriptor only
/// controls whether to Get length. Public Reflect replacements cannot interfere.
#[test]
fn bind_metadata_order() {
    check(include_str!("cases/bind_metadata_order.js"));
}

/// The instance operator reads the method before the prototype and
/// observes each live parent trap, including a transient self reference.
#[test]
fn instance_trap_order() {
    check(include_str!("cases/instance_trap_order.js"));
}

/// Forwarding retains new.target. Only a primitive prototype result
/// needs realm lookup, which observes revocation inside the get trap.
#[test]
fn constructor_realm_after_revocation() {
    check(include_str!("cases/constructor_realm_after_revocation.js"));
}

/// Repeated proxy parent queries resume in the same frame. A dynamic
/// chain can revisit a proxy many times on a small native stack.
#[test]
fn repeated_parent_queries() {
    let program = run(compile(
        &Local,
        include_str!("cases/repeated_parent_queries.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut policy = Policy::default();
            policy.set(Resource::Frames, Limit::Finite(8));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A nested ownKeys trap converts its length before reading elements. An
/// abrupt conversion skips target validation and both lists can be collected again.
#[test]
fn nested_key_list_conversion() {
    check(include_str!("cases/nested_key_list_conversion.js"));
}

/// Each lookup observes the current trap. A getter can revoke its proxy
/// and return null to forward this call, but the next call must fail.
#[test]
fn key_trap_lookup_and_revocation() {
    check(include_str!("cases/key_trap_lookup_and_revocation.js"));
}

/// A proxy list intercepts length conversion and each following Get.
/// Invalid constructors fail before any of those effects.
#[test]
fn argument_trap_order() {
    check(include_str!("cases/argument_trap_order.js"));
}

/// A revoking getter followed by a tail call in the construct trap
/// must preserve the alternate new target and reject a primitive result.
#[test]
fn revoked_construct_tail() {
    check(include_str!("cases/revoked_construct_tail.js"));
}

/// A construct getter can revoke the proxy and return an intercepted
/// callable. Its primitive result must still be checked on the outer frame.
#[test]
fn revoked_construct_trap_still_requires_object() {
    check(include_str!(
        "cases/revoked_construct_trap_still_requires_object.js"
    ));
}

/// Argument diagnostics do not disclose rejected values.
#[test]
fn invalid_arguments() {
    check(include_str!("cases/invalid_arguments.js"));
}

/// Failed key validation does not disclose target key order.
#[test]
fn omitted_key_order() {
    check(include_str!("cases/omitted_key_order.js"));
}
