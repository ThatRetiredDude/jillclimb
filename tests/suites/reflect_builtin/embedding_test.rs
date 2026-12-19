//! Reflect operations, effects and budgets through the public embedding API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};
use jillclimb_host::{Local, run};

/// In both script modes, Reflect honors the explicit receiver. Key conversion
/// precedes descriptor reads, followed by both array length conversions.
#[test]
fn property_effects() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in [
            include_str!("embedding_cases/property_effects.js"),
            // A direct read passes the primitive. Array access exposes one
            // wrapper to both getters. A nested Reflect read can override it.
            include_str!("embedding_cases/property_effects_2.js"),
            include_str!("embedding_cases/property_effects_3.js"),
            include_str!("embedding_cases/property_effects_4.js"),
            include_str!("embedding_cases/property_effects_5.js"),
            include_str!("embedding_cases/property_effects_6.js"),
            include_str!("embedding_cases/property_effects_7.js"),
            include_str!("embedding_cases/property_effects_8.js"),
            // String indices resist deletion. Both Reflect operations
            // must recheck revocation after converting the property key.
            include_str!("embedding_cases/property_effects_9.js"),
            include_str!("embedding_cases/property_effects_10.js"),
            include_str!("embedding_cases/property_effects_11.js"),
        ] {
            let realm = Realm::from_template(&Local, &policy, &template);
            let program = run(compile(&Local, source, options, &policy)).unwrap();
            let result =
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(result, Value::Boolean(true), "{source}");
        }
    }
}

/// Failed descriptor conversion preserves guest exception identity and
/// cannot publish the proposed property.
#[test]
fn exceptions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    let sentinel = execute(include_str!("embedding_cases/exceptions.js")).unwrap();
    let Err(ExecutionError::Exception(thrown)) =
        execute(include_str!("embedding_cases/exceptions_2.js"))
    else {
        panic!("expected guest throw");
    };
    assert_eq!(thrown.raw(), sentinel);
    assert_eq!(
        execute(include_str!("embedding_cases/exceptions_3.js")).unwrap(),
        Value::Boolean(false)
    );
    for (source, kind) in [
        (
            include_str!("embedding_cases/exceptions_4.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("embedding_cases/exceptions_5.js"),
            ErrorKind::Range,
        ),
    ] {
        let Err(ExecutionError::Exception(thrown)) = execute(source) else {
            panic!("expected exception for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(kind));
    }
}

/// Deeply nested native and guest calls use explicit frames. A stricter
/// realm executing the same program terminates at its own frame quota.
#[test]
fn frame_bounds() {
    thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut policy = Policy::default();
            let source = include_str!("embedding_cases/frame_bounds.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(128.0));
            policy.set(Resource::Frames, Limit::Finite(8));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both constructors must be eligible before the argument list is read.
/// A valid alternate target supplies the prototype and new.target.
#[test]
fn forwarded_construction() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    execute(include_str!("embedding_cases/forwarded_construction.js")).unwrap();
    for source in [
        include_str!("embedding_cases/forwarded_construction_2.js"),
        include_str!("embedding_cases/forwarded_construction_3.js"),
        include_str!("embedding_cases/forwarded_construction_4.js"),
        include_str!("embedding_cases/forwarded_construction_5.js"),
        include_str!("embedding_cases/forwarded_construction_6.js"),
    ] {
        let Err(ExecutionError::Exception(thrown)) = execute(source) else {
            panic!("expected exception for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    }
    assert_eq!(
        execute(include_str!("embedding_cases/read_order.js")).unwrap(),
        Value::Number(0.0)
    );
    assert_eq!(
        execute(include_str!("embedding_cases/forwarded_construction_7.js")).unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(
        execute(include_str!("embedding_cases/forwarded_construction_8.js")).unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(
        execute(include_str!("embedding_cases/read_order.js")).unwrap(),
        Value::Number(12_312.0)
    );
    // Symbol has [[Construct]], even though constructing it throws.
    let Err(ExecutionError::Exception(thrown)) =
        execute(include_str!("embedding_cases/forwarded_construction_9.js"))
    else {
        panic!("expected a Symbol construction error");
    };
    assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    assert_eq!(
        execute(include_str!("embedding_cases/read_order.js")).unwrap(),
        Value::Number(1_231_212.0)
    );
}
