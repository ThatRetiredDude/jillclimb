//! Operator regressions through the public compiler and evaluator.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("failed to compile {source} ({error})"));
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("failed to evaluate {source} ({error})"))
}

fn check_modes(source: &str) {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let program = run(compile(&Local, source, options, &Policy::default()))
            .unwrap_or_else(|error| panic!("{source} failed to compile ({error})"));
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed to execute ({error})"));
            assert_eq!(result, Value::Boolean(true), "{source}");
        }
    }
}

/// Both forms of object conversion return a string that cannot be
/// parsed as a `BigInt`. All four orderings must return false.
#[test]
fn fractional_strings_are_unordered() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("hooks_cases/fractional_strings_are_unordered.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A symbol fails numeric conversion before the right hook. Ordering
/// obtains both primitives first and preserves the guest's thrown value.
#[test]
fn conversion_throw_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("hooks_cases/conversion_throw_order.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Addition delays its numeric decision until both default-hint hooks finish.
/// A symbol on the left cannot hide an abrupt completion on the right.
#[test]
fn addition_after_both_hooks() {
    check_modes(include_str!("hooks_cases/addition_after_both_hooks.js"));
}

/// Mixed arithmetic rejects the converted number without inspecting the
/// original objects again or consulting a replacement error constructor.
#[test]
fn mixed_arithmetic_after_conversion() {
    check_modes(include_str!(
        "hooks_cases/mixed_arithmetic_after_conversion.js"
    ));
}

/// Operators observe exact hints and keep separate destinations even
/// when a custom instance check itself performs an observable conversion.
#[test]
fn instance_handler_and_hints() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("hooks_cases/instance_handler_and_hints.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Fallback lookup observes mutations. The callback's code remains
/// callable after the source and the compiled program have been released.
#[test]
fn cross_program_fallback() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        include_str!("hooks_cases/cross_program_fallback.js"),
    );
    assert_eq!(
        eval(
            &realm,
            include_str!("hooks_cases/cross_program_fallback_2.js")
        ),
        Value::Boolean(true)
    );
}

/// An inherited integer index observes the buffer after key coercion.
/// Invalid or detached indices suppress matching prototype properties.
#[test]
fn typed_membership_after_key_conversion() {
    let source = include_str!("hooks_cases/typed_membership_after_key_conversion.js");
    check_modes(source);
}

/// A typed array on the prototype chain checks its live bounds. A
/// successful write creates an unconverted property on the child.
#[test]
fn inherited_typed_references() {
    let source = include_str!("hooks_cases/inherited_typed_references.js");
    check_modes(source);
}

/// Conversion traps receive the same receiver and exact hint as ordinary
/// methods. A proxy sees the converted symbol or integer spelling once.
#[test]
fn intercepted_conversion_and_membership() {
    check_modes(include_str!(
        "hooks_cases/intercepted_conversion_and_membership.js"
    ));
}

/// The next conversion method is read after the prior method returns.
/// An own property installed in between shadows the proxy ancestor.
#[test]
fn intercepted_fallback_is_live() {
    check_modes(include_str!("hooks_cases/intercepted_fallback_is_live.js"));
}

/// The right operand check precedes key conversion. Once conversion
/// starts, a guest throw takes precedence over a revoked proxy error.
#[test]
fn membership_abrupt_order() {
    check_modes(include_str!("hooks_cases/membership_abrupt_order.js"));
}

/// Recursive membership traps use guest frames. A restricted realm cannot
/// catch exhaustion when it executes the same verified program.
#[test]
fn recursive_membership_trap() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("hooks_cases/recursive_membership_trap.js");
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(64));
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

/// Initializing a realm's heap cannot change branch decisions or the
/// binary64 results of scalar conversions, including signed zero and NaN.
#[test]
fn scalar_conversions_across_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let fresh = Realm::new(&Local, &policy);
        let initialized = Realm::new(&Local, &policy);
        // A nonempty string is truthy even when its numeric value is zero.
        assert_eq!(
            eval(
                &initialized,
                include_str!("hooks_cases/scalar_conversions_across_realms.js")
            ),
            Value::Number(0.0)
        );
        for (source, expected) in [
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_2.js"),
                0.0,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_3.js"),
                1.0,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_4.js"),
                0.0,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_5.js"),
                f64::NAN,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_6.js"),
                -0.0,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_7.js"),
                f64::NEG_INFINITY,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_8.js"),
                f64::NAN,
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_9.js"),
                f64::from_bits(1),
            ),
            (
                include_str!("hooks_cases/scalar_conversions_across_realms_10.js"),
                f64::INFINITY,
            ),
        ] {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for realm in [&fresh, &initialized] {
                let Value::Number(actual) = run(realm.execute(&program)).unwrap() else {
                    panic!("wrong branch for {source}");
                };
                assert_eq!(actual.to_bits(), expected.to_bits(), "{source}");
            }
        }
    }
}
