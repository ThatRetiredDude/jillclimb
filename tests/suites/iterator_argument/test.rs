//! Iterator argument validation and abrupt completion through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Every callback role rejects non-callables before reading next. A throwing
/// return accessor cannot replace the fresh intrinsic error or see the argument.
#[test]
fn rejected_callbacks() {
    check(include_str!("cases/rejected_callbacks.js"));
}

/// A revoked callable Proxy is still callable. Empty sources never invoke
/// it, and helpers must defer invoking it until they actually consume a value.
#[test]
fn revoked_callable() {
    check(include_str!("cases/revoked_callable.js"));
}

/// Nested guest close callbacks cannot consume proportional native stack or
/// displace the earlier abrupt completion with a deeper rejection.
#[test]
fn nested_closes() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| check(include_str!("cases/nested_closes.js")))
        .unwrap()
        .join()
        .unwrap();
}

/// Take and drop coerce once and preserve an initiating guest throw.
/// A different failure in the return getter cannot replace the first one.
#[test]
fn limits() {
    check(include_str!("cases/limits.js"));
}

/// Widths and skipped counts reject objects without coercion. A bad width
/// takes precedence over a bad undersized policy and every rejection closes.
#[test]
fn noncoercing_counts() {
    check(include_str!("cases/noncoercing_counts.js"));
}

/// Both directions of a strict length mismatch preserve the first error
/// through reverse closes, even when a return getter or method throws.
#[test]
fn unequal_inputs() {
    check(include_str!("cases/unequal_inputs.js"));
}

/// Join closes before reading next for a rejected separator and after
/// stepping for a rejected element. Close never replaces a guest throw.
#[test]
fn join_conversion_errors() {
    check(include_str!("cases/join_conversion_errors.js"));
}

/// The active Iterator constructor is abstract even through a bound
/// call. A different newTarget supplies its prototype exactly once.
#[test]
fn abstract_constructor() {
    check(include_str!("cases/abstract_constructor.js"));
}

/// A detached setter still protects the original home without inspecting
/// guest names. A child can shadow a throwing inherited property.
#[test]
fn detached_prototype_setters() {
    check(include_str!("cases/detached_prototype_setters.js"));
}
