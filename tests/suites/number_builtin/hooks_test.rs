//! Observable numeric conversions through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Explicit conversion rounds to nearest binary64, including ties and
/// overflow. Numeric predicates distinguish coercing and static methods.
#[test]
fn constructor_and_predicates() {
    let policy = Policy::default();
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    for source in [
        include_str!("hooks_cases/constructor_and_predicates.js"),
        include_str!("hooks_cases/constructor_and_predicates_2.js"),
        include_str!("hooks_cases/constructor_and_predicates_3.js"),
        include_str!("hooks_cases/constructor_and_predicates_4.js"),
        include_str!("hooks_cases/constructor_and_predicates_5.js"),
        include_str!("hooks_cases/constructor_and_predicates_6.js"),
        include_str!("hooks_cases/constructor_and_predicates_7.js"),
        include_str!("hooks_cases/constructor_and_predicates_8.js"),
    ] {
        let realm = Realm::from_template(&Local, &policy, &pristine);
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source} failed to compile: {error}"));
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// A parser obtains the text primitive before converting the radix.
/// A throwing or Symbol-valued text conversion must skip the radix.
#[test]
fn parser_order() {
    let policy = Policy::default();
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    for source in [
        include_str!("hooks_cases/parser_order.js"),
        include_str!("hooks_cases/parser_order_2.js"),
        include_str!("hooks_cases/parser_order_3.js"),
        include_str!("hooks_cases/parser_order_4.js"),
        include_str!("hooks_cases/parser_order_5.js"),
        include_str!("hooks_cases/parser_order_6.js"),
        include_str!("hooks_cases/parser_order_7.js"),
    ] {
        let realm = Realm::from_template(&Local, &policy, &pristine);
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source} failed to compile: {error}"));
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Only explicit Number conversion accepts an integer. Format methods
/// validate the receiver first and keep an object-supplied count present.
#[test]
fn number_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (
            include_str!("hooks_cases/number_errors.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("hooks_cases/number_errors_2.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("hooks_cases/number_errors_3.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("hooks_cases/number_errors_4.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("hooks_cases/number_errors_5.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("hooks_cases/number_errors_6.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("hooks_cases/number_errors_7.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("hooks_cases/number_errors_8.js"),
            ErrorKind::Type,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
            panic!("{source} did not throw");
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(kind), "{source}");
    }
}

/// Each nested Number call and conversion hook consumes a guest frame.
/// Quota failure bypasses guest handlers on a fixed small native stack.
#[test]
fn nested_conversions() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("hooks_cases/nested_conversions.js");
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Frames, Limit::Finite(241));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(120.0));
            policy.set(Resource::Frames, Limit::Finite(240));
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

/// Promise jobs can suspend through several native families, propagating
/// either a value or the original thrown object to the next reaction.
#[test]
fn nested_method_jobs() {
    for policy in [Policy::default(), Policy::permissive()] {
        let pristine = run(Pristine::new(&Local, &policy)).unwrap();
        let source = include_str!("hooks_cases/nested_method_jobs.js");
        let options = CompileOptions::default();
        let start = run(compile(&Local, source, options, &policy)).unwrap();
        let check = run(compile(
            &Local,
            include_str!("hooks_cases/nested_method_jobs_2.js"),
            options,
            &policy,
        ))
        .unwrap();
        for flag in [
            include_str!("hooks_cases/nested_method_jobs_3.js"),
            include_str!("hooks_cases/nested_method_jobs_4.js"),
        ] {
            let toggle = run(compile(&Local, flag, options, &policy)).unwrap();
            let realm = Realm::from_template(&Local, &policy, &pristine);
            run(realm.execute(&toggle)).unwrap();
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Number converts before reading the prototype, while Boolean skips
/// primitive conversion. Revocation only prevents primitive fallback.
#[test]
fn intercepted_wrapper_prototypes() {
    let source = include_str!("hooks_cases/intercepted_wrapper_prototypes.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for limits in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &limits);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Both encodings preserve Number slots and their aliases for a pending
/// job. Map keys equate signed zeros and NaNs without changing a boxed
/// negative zero or the original bytes of a signaling NaN.
#[test]
fn restored_number_slots() {
    let source = include_str!("hooks_cases/restored_number_slots.js");
    let options = CompileOptions::default();
    let policy = Policy::default();
    let start = run(compile(&Local, source, options, &policy)).unwrap();
    let check = run(compile(
        &Local,
        include_str!("hooks_cases/read_verified.js"),
        options,
        &policy,
    ))
    .unwrap();
    for limits in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &limits);
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(false));
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for instance in [&realm, &restored] {
                assert!(run(instance.run_next_job()).unwrap());
                assert!(!run(instance.run_next_job()).unwrap());
                assert_eq!(run(instance.execute(&check)).unwrap(), Value::Boolean(true));
            }
        }
    }
}
