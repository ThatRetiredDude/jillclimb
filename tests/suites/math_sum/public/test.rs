//! Math.sumPrecise through the public compiler and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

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
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// No intermediate rounding or overflow may discard a term. Empty
/// sums and negative zeros retain their sign.
#[test]
fn exact_arrays() {
    check(include_str!("cases/exact_arrays.js"));
}

/// A non-Number after NaN closes the iterator without calling `valueOf`.
/// An exception from return cannot replace the original `TypeError`.
#[test]
fn invalid_value_closes_once() {
    check(include_str!("cases/invalid_value_closes_once.js"));
}

/// Abrupt step completion propagates by identity, even after infinity.
/// `IteratorClose` only applies to errors consuming an obtained value.
#[test]
fn failed_step_does_not_close() {
    check(include_str!("cases/failed_step_does_not_close.js"));
}

/// Nested sums retain separate native register windows on a small
/// stack. Guest handlers cannot intercept frame exhaustion.
#[test]
fn nested_sums() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = String::from(include_str!("cases/nested_sums.js"));
            let policy = Policy::permissive();
            let program =
                run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
            drop(source);
            let mut limited = policy.clone();
            limited.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(101.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Sorting, a precise sum and its iterator getter use three separate
/// windows, including on error and subsequent retry.
#[test]
fn compare_by_sum() {
    check(include_str!("cases/compare_by_sum.js"));
}

/// At -2^53 the neighbor toward zero is one unit away, the other two.
/// Round the exact sum once, including a subnormal term beyond a tie.
#[test]
fn negative_rounding_boundary() {
    check(include_str!("cases/negative_rounding_boundary.js"));
}

/// An exact negative sum at the subnormal boundary needs no rounding,
/// whether supplied as one normal term or two subnormal terms.
#[test]
fn negative_smallest_normal() {
    check(include_str!("cases/negative_smallest_normal.js"));
}

/// Literals, strings, `BigInt` values and exact sums round the same halfway
/// integer. A distant unit breaks the tie in either direction.
#[test]
fn integer_rounding_agrees_across_representations() {
    check(include_str!(
        "cases/integer_rounding_agrees_across_representations.js"
    ));
}

/// The last finite binade rounds to infinity at the midpoint.
/// A unit below the midpoint must survive accumulation and conversion.
#[test]
fn integer_rounding_at_overflow() {
    check(include_str!("cases/integer_rounding_at_overflow.js"));
}
