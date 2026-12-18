//! Shared locale-list services exercised through public bytecode and realms.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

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
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// List length is captured once. Each entry is read when reached and the
/// canonical spelling of an earlier entry survives later mutations.
#[test]
fn ordered_entries() {
    check(include_str!("cases/ordered_entries.js"));
}

/// No method rereads its input after obtaining the matcher. A regional
/// request retains canonical extensions and each result is a fresh array.
#[test]
fn supported_services() {
    check(include_str!("cases/supported_services.js"));
}

/// Constructors and static methods agree on aliased requests. Finding a
/// match cannot suppress a later read or move it past the options.
#[test]
fn constructor_and_static_selection() {
    check(include_str!("cases/constructor_and_static_selection.js"));
}

/// Proxy presence tests precede reads and skip holes. Only the matcher is
/// read from options and every get receives its original proxy.
#[test]
fn observed_properties() {
    check(include_str!("cases/observed_properties.js"));
}

/// An initialized Locale bypasses user conversion. An object that converts
/// to a valid non-string primitive is interpreted using its string spelling.
#[test]
fn converted_elements() {
    check(include_str!("cases/converted_elements.js"));
}

/// Reject malformed or abrupt entries before reading options, even for a
/// language that the service would omit and for huge declared lengths.
#[test]
fn list_errors_first() {
    check(include_str!("cases/list_errors_first.js"));
}

/// Absent options never read inherited keys. Primitive options are boxed
/// before inherited matcher access and preserve the getter receiver.
#[test]
fn option_wrapping() {
    check(include_str!("cases/option_wrapping.js"));
}

/// Each nested matcher keeps its staged tags on the guest stack. A finite
/// guest-frame limit stops the whole evaluation even inside a catch.
#[test]
fn nested_matchers() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = include_str!("cases/nested_matchers.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(24));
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
