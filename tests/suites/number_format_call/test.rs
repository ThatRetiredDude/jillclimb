//! Plural selection through the public compiler, realm and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn expect_true(source: &str) {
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

/// The service-specific options precede the shared digit options.
/// Inactive fraction bounds are read without converting their values.
#[test]
fn option_and_conversion_order() {
    expect_true(include_str!("cases/option_and_conversion_order.js"));
}

/// Reading a proxy newTarget's prototype precedes every option.
/// Revocation only prevents fallback for a non-object trap result.
#[test]
fn constructor_prototypes() {
    expect_true(include_str!("cases/constructor_prototypes.js"));
}

/// Cardinal and ordinal selection keep visible zeros and signed
/// rounding. Ranges compare the formatted magnitudes of both endpoints.
#[test]
fn exact_inputs() {
    expect_true(include_str!("cases/exact_inputs.js"));
}

/// Reflection creates a fresh ordered record and category array.
/// Unsupported locale fallback cannot retain irrelevant Unicode keys.
#[test]
fn reflection() {
    expect_true(include_str!("cases/reflection.js"));
}

/// Rounded digits, visible zeros and compact scale participate in
/// locale-specific rules. Integer residues must survive beyond binary64.
#[test]
fn regional_categories() {
    expect_true(include_str!("cases/regional_categories.js"));
}

/// In CLDR 49, French standard cardinals distinguish 1 from integral
/// multiples of a million even when the coefficient has 18 trailing zeros.
#[test]
fn french_large_million_multiple() {
    expect_true(include_str!("cases/french_large_million_multiple.js"));
}

/// A range may differ from both endpoints, unless rounding gives the
/// same unsigned decimal string. Canonical filtering preserves extensions.
#[test]
fn regional_ranges() {
    expect_true(include_str!("cases/regional_ranges.js"));
}

/// Brand and presence checks precede conversion. The second conversion
/// occurs after a NaN but cannot run after the first throws.
#[test]
fn abrupt_completions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    eval(include_str!("cases/abrupt_completions.js")).unwrap();
    for (source, kind, log) in [
        (
            include_str!("cases/abrupt_completions_2.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_3.js"),
            ErrorKind::Range,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_4.js"),
            ErrorKind::Range,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_5.js"),
            ErrorKind::Range,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_6.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_7.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_8.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_9.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/abrupt_completions_10.js"),
            ErrorKind::Range,
            "numberend",
        ),
    ] {
        eval(include_str!("cases/abrupt_completions_11.js")).unwrap();
        let result = eval(source);
        let Err(ExecutionError::Exception(value)) = result else {
            panic!("{source} returned {result:?}");
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind), "{source}");
        assert_eq!(
            eval(&format!(
                include_str!("cases/abrupt_completions.js.in"),
                log = log
            ))
            .unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
    for source in [
        include_str!("cases/abrupt_completions_12.js"),
        include_str!("cases/abrupt_completions_13.js"),
        include_str!("cases/abrupt_completions_14.js"),
    ] {
        assert!(matches!(
            eval(source),
            Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Boolean(true)
        ));
    }
}

/// Restoring either encoding preserves an alias, signed rounding,
/// and exactly the cumulative fuel of uninterrupted execution.
#[test]
fn snapshot_selection() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        include_str!("cases/snapshot_selection.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        include_str!("cases/snapshot_selection_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let saved = live.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut output.input())).unwrap();
        for instance in [&live, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let a = live.snapshot(&mut Output::new(encoding)).unwrap();
        let b = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            a.budget().used(Resource::Fuel),
            b.budget().used(Resource::Fuel)
        );

        let mut strict = Policy::permissive();
        strict.set(
            Resource::Fuel,
            Limit::Finite(saved.budget().used(Resource::Fuel)),
        );
        let limited = run(Realm::restore(&Local, &strict, &saved, &mut output.input())).unwrap();
        assert!(jillclimb_host::poll(limited.execute(&later)).is_pending());
    }
}

/// Recursive coercion occupies metered guest frames on a small
/// native stack. The guest cannot catch a failure at the frame limit.
#[test]
fn nested_plural_arguments() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_plural_arguments.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(240));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            policy.set(Resource::Frames, Limit::Finite(241));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Half-even applies to the increment grid. Exact decimal tails on
/// either side of a midpoint must survive formatting and plural selection.
#[test]
fn decimal_tails_near_increment_ties() {
    expect_true(include_str!("cases/decimal_tails_near_increment_ties.js"));
}
