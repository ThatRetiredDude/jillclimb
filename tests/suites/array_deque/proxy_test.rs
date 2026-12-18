//! Array removal and insertion through trapped property operations.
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
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// A primitive can inherit the largest array-like length. Overflow must
/// throw before reading the last item or writing the first extra one.
#[test]
fn primitive_insertion_at_length_bound() {
    check(include_str!(
        "proxy_cases/primitive_insertion_at_length_bound.js"
    ));
}

/// Backward moves across large gaps retain ordered effects on own and
/// inherited keys, even when the final array length overflows.
#[test]
fn sparse_unshift_at_length_bound() {
    check(include_str!(
        "proxy_cases/sparse_unshift_at_length_bound.js"
    ));
}

/// A proxy in the prototype chain sees the same primitive box on read
/// and write. An abrupt presence test preserves the preceding move.
#[test]
fn intercepted_primitive_move() {
    check(include_str!("proxy_cases/intercepted_primitive_move.js"));
}

/// A proxy revoked during a read can block the next deletion directly
/// or intercept the next assignment through the receiver's prototype.
#[test]
fn revoked_between_read_and_edit() {
    check(include_str!("proxy_cases/revoked_between_read_and_edit.js"));
}

/// Empty calls still set length. The removed element is read directly,
/// then each moved element is checked for presence. Deletion precedes
/// the final length update and rejection prevents subsequent operations.
#[test]
fn observable_deque() {
    let setup = include_str!("proxy_cases/observable_deque_setup.js");
    for body in [
        include_str!("proxy_cases/observable_deque.js"),
        include_str!("proxy_cases/observable_deque_2.js"),
        include_str!("proxy_cases/observable_deque_3.js"),
        include_str!("proxy_cases/observable_deque_4.js"),
        include_str!("proxy_cases/observable_deque_5.js"),
        include_str!("proxy_cases/observable_deque_6.js"),
        include_str!("proxy_cases/observable_deque_7.js"),
        include_str!("proxy_cases/observable_deque_8.js"),
    ] {
        let source = format!("{setup}{body}");
        check(&source);
    }
}

/// A getter-only inherited destination makes shift throw even in a sloppy
/// caller. A later attempt with a setter receives the original array.
#[test]
fn shift_through_inherited_accessor() {
    check(include_str!(
        "proxy_cases/shift_through_inherited_accessor.js"
    ));
}

/// Writes beyond a primitive String's own indices can reach a setter.
/// Earlier writes to its box remain observable after the eventual error.
#[test]
fn observable_box() {
    for script in [
        include_str!("proxy_cases/observable_box.js"),
        include_str!("proxy_cases/observable_box_2.js"),
        include_str!("proxy_cases/observable_box_3.js"),
        include_str!("proxy_cases/observable_box_4.js"),
    ] {
        check(script);
    }
}

/// A primitive can inherit a sparse length too large for a physical
/// array. The first getter can still terminate either shift operation.
#[test]
fn sparse_primitive_stops_at_first_getter() {
    check(include_str!(
        "proxy_cases/sparse_primitive_stops_at_first_getter.js"
    ));
}

/// Push ignores a normal setter result but rejects a false proxy write.
/// Rejection of the first index also prevents the final length update.
#[test]
fn setter_and_trap_results() {
    check(include_str!("proxy_cases/setter_and_trap_results.js"));
}
