//! Relative times through the public compiler and realm APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// One compiled script runs in independent realms. Mutating the
/// constructor and resolved options cannot change a formatter's slots.
#[test]
fn isolated_time() {
    let source = String::from(include_str!("cases/isolated_time.js"));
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

/// Locale and option reads interleave with guest conversions. The
/// formatter accepts inherited getters and observes subsequent mutations.
#[test]
fn observable_inputs() {
    let source = include_str!("cases/observable_inputs.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Primitive options retain a single wrapper when an inherited getter
/// observes it. Identical digit overrides preserve the requested extension.
#[test]
fn inherited_options() {
    let source = include_str!("cases/inherited_options.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Invalid receivers fail before argument conversion. A non-finite
/// number fails after unit conversion, so an earlier unit throw survives.
#[test]
fn abrupt_inputs() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    eval(include_str!("cases/abrupt_inputs.js")).unwrap();
    for (source, expected) in [
        (include_str!("cases/abrupt_inputs_2.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_3.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_4.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_5.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_6.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_7.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_8.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_9.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_10.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_11.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_12.js"), ErrorKind::Type),
        (include_str!("cases/abrupt_inputs_13.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_14.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_15.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_16.js"), ErrorKind::Range),
        (include_str!("cases/abrupt_inputs_17.js"), ErrorKind::Type),
    ] {
        let outcome = eval(source);
        let Err(ExecutionError::Exception(reason)) = outcome else {
            panic!("expected {expected:?} for {source}, got {outcome:?}");
        };
        assert_eq!(
            realm.error_kind(reason).unwrap(),
            Some(expected),
            "{source}"
        );
    }
    for (source, expected) in [
        (include_str!("cases/abrupt_inputs_18.js"), true),
        (include_str!("cases/abrupt_inputs_19.js"), true),
        (include_str!("cases/abrupt_inputs_20.js"), false),
        (include_str!("cases/abrupt_inputs_21.js"), true),
    ] {
        assert!(
            matches!(eval(source),Err(ExecutionError::Exception(value)) if value.raw() == Value::Boolean(expected)),
            "{source}"
        );
    }
}

/// Both codecs preserve aliases, typed options and remaining budget.
#[test]
fn snapshot_roundtrip() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        include_str!("cases/snapshot_roundtrip.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        include_str!("cases/snapshot_roundtrip_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let resumed = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &resumed] {
            assert_eq!(run(realm.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let mut restricted = policy.clone();
        restricted.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let realm = run(Realm::restore(
            &Local,
            &restricted,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(jillclimb_host::poll(realm.execute(&later)).is_pending());
    }
}

/// Nested conversions use metered guest frames. Exhaustion bypasses
/// catch handlers, and one more permitted frame completes on a small stack.
#[test]
fn nested_callbacks() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_callbacks.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            for limit in [240, 241] {
                let mut policy = Policy::permissive();
                policy.set(Resource::Frames, Limit::Finite(limit));
                let realm = Realm::new(&Local, &policy);
                let outcome = run(std::pin::pin!(realm.execute(&program)));
                if limit == 240 {
                    assert!(matches!(
                        outcome,
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                    ));
                } else {
                    assert_eq!(outcome.unwrap(), Value::Boolean(true));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Prototype access precedes locale conversion. Results must use the
/// intrinsic brand even when the new target supplies a different prototype.
#[test]
fn prototype_before_locales() {
    let source = include_str!("cases/prototype_before_locales.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Revoking a proxy during the prototype read still permits an object
/// result. A primitive result requires realm lookup and fails immediately.
#[test]
fn revocable_target() {
    let source = include_str!("cases/revocable_target.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Read locale indices only when present. An inherited options proxy
/// observes the original options object and the effect of earlier reads.
#[test]
fn intercepted_inputs() {
    let source = include_str!("cases/intercepted_inputs.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Static filtering preserves complete canonical requests. Construction
/// resolves one available prefix and honors only the selected digit keyword.
#[test]
fn regional_locales() {
    let source = include_str!("cases/regional_locales.js");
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

/// A throwing prototype getter skips locale reads. A primitive result must
/// pay for following bound targets even when a restored constructor is used.
#[test]
fn metered_constructor_realm() {
    let policy = Policy::permissive();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/metered_constructor_realm.js"));
    let direct = script(include_str!("cases/metered_constructor_realm_2.js"));
    let fallback = script(include_str!("cases/metered_constructor_realm_3.js"));
    let abrupt = script(include_str!("cases/metered_constructor_realm_4.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut saved).unwrap();
        let restore = |limit| {
            let mut limits = policy.clone();
            limits.set(Resource::Fuel, limit);
            run(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap()
        };
        let measure = |realm: &Realm<'_, Local>, program, expected| {
            assert_eq!(run(realm.execute(program)).unwrap(), expected);
            let end = realm.snapshot(&mut Output::new(encoding)).unwrap();
            end.budget().used(Resource::Fuel)
        };
        let early = measure(&realm, &abrupt, Value::Number(2.0));
        let supplied = measure(&restore(Limit::Unlimited), &direct, Value::Boolean(true));
        let walked = measure(&restore(Limit::Unlimited), &fallback, Value::Boolean(true));
        assert!(early < supplied && supplied < walked);
        for (program, cap, expected) in [
            (&abrupt, early, Value::Number(2.0)),
            (&direct, supplied, Value::Boolean(true)),
            (&fallback, walked, Value::Boolean(true)),
        ] {
            assert_eq!(
                measure(&restore(Limit::Finite(cap)), program, expected),
                cap
            );
        }
        for cap in [early, supplied, walked - 1] {
            assert!(
                jillclimb_host::poll(restore(Limit::Finite(cap)).execute(&fallback)).is_pending()
            );
        }
    }
}
