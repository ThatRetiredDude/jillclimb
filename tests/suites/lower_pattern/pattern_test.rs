#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_bytecode::{Condition, Constant, Instruction, Target};
use jillclimb_host::{Local, run};

const ITERATOR: &str = include_str!("pattern_cases/iterator.js");

fn expect(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let result = run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    assert_eq!(result, Value::Number(expected), "{source}");
}

/// Evaluate computed names before targets and targets before property reads.
/// Only undefined selects a default, and assignment returns the original input.
#[test]
fn object_assignment_order() {
    for (source, result) in [
        (
            include_str!("pattern_cases/object_assignment_order.js"),
            7.0,
        ),
        (
            include_str!("pattern_cases/object_assignment_order_2.js"),
            3.0,
        ),
        (
            include_str!("pattern_cases/object_assignment_order_3.js"),
            1.0,
        ),
        (
            include_str!("pattern_cases/object_assignment_order_4.js"),
            0.0,
        ),
        (
            include_str!("pattern_cases/object_assignment_order_5.js"),
            8.0,
        ),
    ] {
        expect(source, result);
    }
}

/// Destructured catch bindings have their own scope. Failure while
/// initializing the binding propagates through the enclosing finally.
#[test]
fn catch_bindings() {
    expect(include_str!("pattern_cases/catch_bindings.js"), 2.0);
    expect(include_str!("pattern_cases/catch_bindings_2.js"), 7.0);
    expect(include_str!("pattern_cases/catch_bindings_3.js"), 3.0);
}

/// Advancing in `return()` exposes the number of closes. A live iterator
/// closes once, including for an empty pattern or an abrupt binding.
#[test]
fn iterator_lifetime() {
    for (source, result) in [
        (include_str!("pattern_cases/iterator_lifetime.js"), 1.0),
        (include_str!("pattern_cases/iterator_lifetime_2.js"), 24.0),
        (include_str!("pattern_cases/iterator_lifetime_3.js"), 2.0),
        (include_str!("pattern_cases/iterator_lifetime_4.js"), 1.0),
        (include_str!("pattern_cases/iterator_lifetime_5.js"), 2.0),
        (include_str!("pattern_cases/iterator_lifetime_6.js"), 0.0),
        (include_str!("pattern_cases/iterator_lifetime_7.js"), 73.0),
        (include_str!("pattern_cases/iterator_lifetime_8.js"), 1.0),
        (include_str!("pattern_cases/iterator_lifetime_9.js"), 4.0),
    ] {
        expect(
            &format!(
                include_str!("pattern_cases/iterator_lifetime.js.in"),
                ITERATOR = ITERATOR,
                source = source
            ),
            result,
        );
    }
}

/// Rest drains the iterator into a fresh array. Exhaustion skips any
/// further calls and close, while empty rest still binds an array.
#[test]
fn array_rest() {
    for (source, result) in [
        (include_str!("pattern_cases/array_rest.js"), 8.0),
        (include_str!("pattern_cases/array_rest_2.js"), 7.0),
        (include_str!("pattern_cases/array_rest_3.js"), 4.0),
        (include_str!("pattern_cases/array_rest_4.js"), 4.0),
    ] {
        expect(
            &format!(
                include_str!("pattern_cases/iterator_lifetime.js.in"),
                ITERATOR = ITERATOR,
                source = source
            ),
            result,
        );
    }
}

/// Returning from a suspended default closes live iterators from the
/// inside out. A failing close must supersede the return exactly once.
#[test]
fn generator_return_in_nested_pattern() {
    let source = include_str!("pattern_cases/generator_return_in_nested_pattern.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let op = |i| program.instruction(Target(i)).unwrap();
    let site = (0..program.layout().instructions)
        .find(|&i| matches!(op(i), Instruction::Yield { .. }))
        .unwrap();
    let Instruction::Yield {
        dst: pending,
        returned,
        ..
    } = op(site)
    else {
        panic!("expected yield")
    };
    let Instruction::Jump { target: resumed } = op(site + 1) else {
        panic!("expected normal resume")
    };
    let mut guards = Vec::new();
    let mut closes = Vec::new();
    for i in returned.0..resumed.0 {
        match op(i) {
            Instruction::Branch {
                test,
                when: Condition::Truthy,
                target,
            } => {
                let Instruction::LoadConstant { dst, constant } = op(i + 1) else {
                    panic!("missing done flag")
                };
                assert_eq!(dst, test);
                assert_eq!(program.constant(constant), Some(Constant::Boolean(true)));
                guards.push((i, target.0));
            }
            Instruction::Call {
                dst,
                callee,
                count: 0,
            } => {
                let Instruction::Move { src: iterator, .. } = op(i - 1) else {
                    panic!("missing receiver")
                };
                assert!(dst.0 > pending.0 && callee.0 > pending.0);
                let (start, end) = guards.pop().unwrap();
                assert!(start < i && i < end);
                closes.push(iterator);
            }
            _ => {}
        }
    }
    assert!(guards.is_empty());
    let [inner, outer] = closes.as_slice() else {
        panic!("missing close")
    };
    assert!(inner.0 > outer.0);
}

/// Name a static key losslessly. Failed coercion must not evaluate
/// a computed name, an assignment target or its default.
#[test]
fn nullish_pattern_diagnostics() {
    expect(
        include_str!("pattern_cases/nullish_pattern_diagnostics.js"),
        0.0,
    );
}

/// Empty patterns don't call next. A missing next carries the actual
/// source span of the nonempty pattern and cannot trigger a second close.
#[test]
fn missing_pattern_next() {
    expect(include_str!("pattern_cases/missing_pattern_next.js"), 21.0);
}

/// A primitive next result marks the iterator done. A primitive return
/// result fails after assignment or break. An earlier throw takes precedence.
#[test]
fn invalid_pattern_results() {
    expect(
        include_str!("pattern_cases/invalid_pattern_results.raw.js"),
        3.0,
    );
}
