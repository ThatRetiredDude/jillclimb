//! Array iterator re-entry and exceptions through the public embedding API.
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
        let value = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// An enclosing length read keeps its saved index and preserves completion
/// if a nested next call clears the iterated object.
#[test]
fn length_reentry() {
    check(include_str!("cases/length_reentry.js"));
}

/// A throwing length conversion leaves the index alone. A subsequent index
/// getter sees the advanced cursor and can consume a second entry.
#[test]
fn elements_advance_before_access() {
    check(include_str!("cases/elements_advance_before_access.js"));
}

/// Key iteration reads the current length without touching indexed getters.
#[test]
fn keys_ignore_values() {
    check(include_str!("cases/keys_ignore_values.js"));
}

/// Proxy traps observe an unadvanced cursor on length failure and an
/// advanced cursor on indexed access. Iteration never tests presence.
#[test]
fn intercepted_reads() {
    check(include_str!("cases/intercepted_reads.js"));
}

/// A plain receiver may inherit integer-indexed elements. Its own
/// length is live and a missing inherited index yields undefined.
#[test]
fn inherited_typed_elements() {
    check(include_str!("cases/inherited_typed_elements.js"));
}
