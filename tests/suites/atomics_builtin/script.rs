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
    .unwrap_or_else(|e| panic!("{source} {e:?}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Integer update and comparison wrap to the selected element width.
/// Aliases of the same shared block interpret signed results independently.
#[test]
fn integer_aliases() {
    check(include_str!("script_cases/integer_aliases.js"));
    check(include_str!("script_cases/integer_aliases_2.js"));
}

/// An index is checked against the initial length. Comparison and
/// replacement conversions may resize the buffer before the final access.
#[test]
fn resize_during_conversion() {
    check(include_str!("script_cases/resize_during_conversion.js"));
}

/// Immediate asynchronous waits expose ordinary results and synchronous
/// waits cannot block this agent even when a timeout is zero.
#[test]
fn nonblocking_agent() {
    check(include_str!("script_cases/nonblocking_agent.js"));
}
