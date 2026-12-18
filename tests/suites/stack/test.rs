//! Exercise the linked interpreter with a small native stack.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;
use std::thread;

use jillclimb::{CompileError, CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

const DEPTH: usize = 8192;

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

/// Compact search, reindexing, append and repeated integer lookup
/// must all fit the same native poll stack, even with multi-limb values.
#[test]
fn bigint_growth() {
    check_pinned(include_str!("cases/bigint_growth.js"), Value::Boolean(true));
}

fn check_pinned(source: &str, expected: Value) {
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
                .stack_size(64 * 1024)
                .spawn_scoped(scope, move || run(execution))
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(result.unwrap(), expected);
    }
}
