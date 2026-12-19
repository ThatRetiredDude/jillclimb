//! Exercise the linked interpreter with a small native stack.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;
use std::thread;

use jillclimb::{CompileError, CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

const DEPTH: usize = 8192;
const CALLBACK_STACK: usize = 128 * 1024;

/// Parsing, lowering, execution and cleanup on both success and syntax failure
/// must tolerate guest nesting much deeper than the native stack can hold.
#[test]
fn deeply_nested_expression() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                // The last digit moves an exact halfway case just above the
                // midpoint between 1 and the next binary64 value.
                let midpoint = "1.00000000000000011102230246251565404236316680908203125";
                let mut source = format!(
                    include_str!("cases/deeply_nested_expression.js.in"),
                    "(-".repeat(DEPTH),
                    "0".repeat(1024),
                    ")".repeat(DEPTH - 1),
                    midpoint = midpoint
                );
                let options = CompileOptions::default();
                assert!(matches!(
                    run(compile(&Local, &source, options, &policy)),
                    Err(CompileError::Syntax { .. })
                ));
                source.push(')');
                let program = run(compile(&Local, &source, options, &policy)).unwrap();
                drop(source);
                let realm = Realm::new(&Local, &policy);
                let value = run(realm.execute(&program)).unwrap();
                assert_eq!(value, Value::Number(1.0_f64.next_up()));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Class heritage reads must preserve the receiver and thrown identity. After
/// an argument-list spread, yielding must defer the remaining expressions
/// without losing the `BigInt` or re-evaluating the `for-in` cursor.
#[test]
fn arguments_survive_yield_between_heritage_and_literal_evaluation() {
    let source =
        include_str!("cases/arguments_survive_yield_between_heritage_and_literal_evaluation.js");
    check_pinned(source, Value::Number(42.0));
}

/// A prepared sort must leave room for indexed proxy traps on the poll stack.
#[test]
fn sort_proxy() {
    check_pinned(include_str!("cases/sort_proxy.js"), Value::Boolean(true));
}

/// Typed constructors must finish iteration and write items on the poll stack.
#[test]
fn typed_iterables() {
    check_pinned(
        include_str!("cases/typed_iterables.js"),
        Value::Boolean(true),
    );
}

/// Replacement resumes rendering after one callback or a sequence of callbacks.
#[test]
fn replace_callback() {
    check_stack(
        include_str!("cases/replace_callback.js"),
        Value::Boolean(true),
        CALLBACK_STACK,
    );
}

/// Reading flags through a proxy can reenter JavaScript after the match trap.
#[test]
fn replace_all_proxy() {
    check_pinned(
        include_str!("cases/replace_all_proxy.js"),
        Value::Boolean(true),
    );
}

/// Numeric locale and range conversion resume on the small poll stack.
#[test]
fn intl_numeric() {
    check_pinned(include_str!("cases/intl_numeric.js"), Value::Boolean(true));
}

/// Matcher setup must leave stack space for converting a guest limit.
#[test]
fn regexp_split_limit() {
    check_stack(
        include_str!("cases/regexp_split_limit.js"),
        Value::Boolean(true),
        CALLBACK_STACK,
    );
}

/// Compact search, reindexing, append and repeated integer lookup
/// must all fit the same native poll stack, even with multi-limb values.
#[test]
fn bigint_growth() {
    check_pinned(include_str!("cases/bigint_growth.js"), Value::Boolean(true));
}

/// JSON callbacks resume on the same small native stack as guest code.
#[test]
fn json_callbacks() {
    check_pinned(
        include_str!("cases/json_callbacks.js"),
        Value::Boolean(true),
    );
}

fn check_pinned(source: &str, expected: Value) {
    check_stack(source, expected, 64 * 1024);
}

fn check_stack(source: &str, expected: Value, bytes: usize) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        // Construct, pin and drop on this thread. The worker only polls.
        let execution = pin!(realm.execute(&program));
        let result = thread::scope(|scope| {
            thread::Builder::new()
                .stack_size(bytes)
                .spawn_scoped(scope, move || run(execution))
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(result.unwrap(), expected);
    }
}

/// Resuming species construction leaves stack space for proxy index reads.
#[test]
fn flat_proxy() {
    check_pinned(include_str!("cases/flat_proxy.js"), Value::Boolean(true));
}

/// Global matching leaves room for guest conversion of a getter's result.
#[test]
fn regexp_match_getter() {
    check_pinned(
        include_str!("cases/regexp_match_getter.js"),
        Value::Boolean(true),
    );
}

/// Indexed Array.fromAsync completes or parks on the small poll stack.
#[test]
fn array_from_async() {
    check_stack(
        include_str!("cases/array_from_async.js"),
        Value::Boolean(true),
        CALLBACK_STACK,
    );
}
