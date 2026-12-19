//! Intl formatters through the public compiler, realm and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource,
    Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Compiled code survives its source and uses independent formatter
/// caches in each realm. Exact string inputs retain digits beyond 2^53.
#[test]
fn isolated_formatters() {
    let source = String::from(include_str!("cases/isolated_formatters.js"));
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Restore preserves bound-function aliases, supplementary digits and
/// the spent budget under both embedder-selected encodings.
#[test]
fn restored_bound_function() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        include_str!("cases/restored_bound_function.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        include_str!("cases/restored_bound_function_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let original = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );

        let mut restricted = Policy::permissive();
        restricted.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &restricted,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(jillclimb_host::poll(restricted.execute(&later)).is_pending());
    }
}

/// A restored formatter pays for both units of each supplementary digit.
/// Exhausting fuel during a guest try block bypasses its catch handler.
#[test]
fn supplementary_digits_cost_fuel() {
    let policy = Policy::permissive();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/supplementary_digits_cost_fuel.js"));
    let ascii = script(include_str!("cases/supplementary_digits_cost_fuel_2.js"));
    let wide = script(include_str!("cases/supplementary_digits_cost_fuel_3.js"));
    let expected = format!("𝟏.{}", "𝟎".repeat(100));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let start = realm.snapshot(&mut saved).unwrap();
        let restore = |limit| {
            let mut limits = Policy::permissive();
            limits.set(Resource::Fuel, limit);
            run(Realm::restore(&Local, &limits, &start, &mut saved.input())).unwrap()
        };
        let measure = |realm: &Realm<'_, Local>, program, text: &str| {
            let ValueHandle::String(id) = run(realm.execute_value(program)).unwrap() else {
                panic!("expected a localized string")
            };
            realm
                .with_string(id, |units| {
                    assert!(units.iter().copied().eq(text.encode_utf16()));
                })
                .unwrap();
            realm
                .snapshot(&mut Output::new(encoding))
                .unwrap()
                .budget()
                .used(Resource::Fuel)
        };
        let narrow = measure(&realm, &ascii, &format!("1.{}", "0".repeat(100)));
        let total = measure(&restore(Limit::Unlimited), &wide, &expected);
        assert!(total >= narrow + 101);
        assert_eq!(
            measure(&restore(Limit::Finite(total)), &wide, &expected),
            total
        );
        for cap in [narrow, total - 1] {
            assert!(jillclimb_host::poll(restore(Limit::Finite(cap)).execute(&wide)).is_pending());
        }
    }
}

/// Brand and input checks raise typed guest errors, in the order the
/// locale, option and range algorithms require.
#[test]
fn guest_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (include_str!("cases/guest_errors.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_2.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_3.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_4.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_5.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_6.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_7.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_8.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_9.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_10.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_11.js"), ErrorKind::Type),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let outcome = run(realm.execute(&program));
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("expected {kind:?} for {source}, observed {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
    }
}

/// Omitting the date cannot reveal a host clock without a capability,
/// including when execution quotas are disabled.
#[test]
fn no_ambient_clock() {
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(
            &Local,
            include_str!("cases/no_ambient_clock.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// Range calls validate presence before conversion. A Symbol stops at
/// its endpoint, but checking for `NaN` waits until both conversions finish.
#[test]
fn range_conversion_order() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    let source = include_str!("cases/range_conversion_order.js");
    assert_eq!(evaluate(source).unwrap(), Value::Boolean(true));
    for (source, kind, log) in [
        (
            include_str!("cases/range_conversion_order_2.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/range_conversion_order_3.js"),
            ErrorKind::Type,
            "",
        ),
        (
            include_str!("cases/range_conversion_order_4.js"),
            ErrorKind::Range,
            "end",
        ),
        (
            include_str!("cases/range_conversion_order_5.js"),
            ErrorKind::Range,
            "end",
        ),
    ] {
        evaluate(include_str!("cases/range_conversion_order_6.js")).unwrap();
        let outcome = evaluate(source);
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("{source} {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
        assert_eq!(
            evaluate(&format!(
                include_str!("cases/range_conversion_order.js.in"),
                log = log
            ))
            .unwrap(),
            Value::Boolean(true)
        );
    }
    let thrown = evaluate(include_str!("cases/range_conversion_order_7.js"));
    assert!(matches!(
        thrown,
        Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Boolean(true)
    ));
}

/// A large localized range and nested formatting callbacks fit the
/// public VM's bounded native stack.
#[test]
fn native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = include_str!("cases/native_stack.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Every formatter creates a fresh record with locale first. Defining that
/// writable data property must bypass an inherited setter.
#[test]
fn resolved_options_are_own_data() {
    let source = include_str!("cases/resolved_options_are_own_data.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}
