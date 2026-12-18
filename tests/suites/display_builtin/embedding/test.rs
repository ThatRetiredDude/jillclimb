//! Public embedding regressions for ECMA-402 display names.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Compile once. Locale entries, getters and string conversions run once
/// in order in both realms, including a nested call to the same service.
#[test]
fn observable_reads() {
    let source = String::from(include_str!("cases/observable_reads.js"));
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

/// Wrong brands, a missing type and primitive options raise `TypeError`.
/// Supplied invalid strings raise `RangeError` even when fallback is disabled.
#[test]
fn validation_order() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate(include_str!("cases/validation_order.js")).unwrap();
    for (source, kind) in [
        (include_str!("cases/validation_order_2.js"), ErrorKind::Type),
        (
            include_str!("cases/validation_order_3.js"),
            ErrorKind::Range,
        ),
        (include_str!("cases/validation_order_4.js"), ErrorKind::Type),
        (include_str!("cases/validation_order_5.js"), ErrorKind::Type),
        (
            include_str!("cases/validation_order_6.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("cases/validation_order_7.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("cases/validation_order_8.js"),
            ErrorKind::Range,
        ),
        (include_str!("cases/validation_order_9.js"), ErrorKind::Type),
        (
            include_str!("cases/validation_order_10.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("cases/validation_order_11.js"),
            ErrorKind::Type,
        ),
    ] {
        let result = evaluate(source);
        let Err(ExecutionError::Exception(value)) = result else {
            panic!("{source} returned {result:?}")
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind), "{source}");
    }
    assert_eq!(
        evaluate(include_str!("cases/validation_order_12.js")).unwrap(),
        Value::Boolean(true)
    );
}

/// Every kind of display name and aliases of the service keep the same
/// settings and fuel usage through both snapshot encodings.
#[test]
fn restored_names() {
    let policy = Policy::default();
    let compile_script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let first = compile_script(include_str!("cases/restored_names.js"));
    let later = compile_script(include_str!("cases/restored_names_2.js"));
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
        let live = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let copy = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            live.budget().used(Resource::Fuel),
            copy.budget().used(Resource::Fuel)
        );
    }
}

/// Static filtering uses the borrowed method's service. All list entries
/// are converted before the matcher can mutate them or reenter the constructor.
#[test]
fn locale_selection() {
    let source = include_str!("cases/locale_selection.js");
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

/// Nested conversions suspend in guest frames. Each resumed translation
/// uses the original locale on a small, fixed native stack.
#[test]
fn nested_conversions() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = include_str!("cases/nested_conversions.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A proxy revoked during a prototype trap permits an object result.
/// Realm fallback for a primitive fails before tag or option conversion.
#[test]
fn intercepted_constructors() {
    let source = include_str!("cases/intercepted_constructors.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// With code fallback disabled, every advertised calendar has an English
/// name. Well-formed unknown codes and malformed codes remain distinct.
#[test]
fn advertised_calendars() {
    let source = include_str!("cases/advertised_calendars.js");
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
