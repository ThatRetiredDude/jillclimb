//! Number equality in property descriptors, array searches and collection indexes.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, ValueHandle, compile};
use jillclimb_float_status::assert_status_preserved;
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const SIGNALING: f64 = f64::from_bits(f64::INFINITY.to_bits() | 1);
const SUBNORMAL: f64 = f64::from_bits(1);

/// Frozen properties compare even distinct NaN encodings without arithmetic.
#[test]
fn frozen_descriptor() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("numeric_keys_cases/descriptor.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let method = run(realm.execute_owned_object(&program)).unwrap().unwrap();
    for (value, next, accepted) in [
        (0.0, -0.0, false),
        (f64::NAN, f64::NAN, true),
        (SIGNALING, SIGNALING, true),
        (SIGNALING, -SIGNALING, true),
        (f64::NAN, SIGNALING, true),
        (SUBNORMAL, 0.0, false),
    ] {
        let args = [ValueHandle::Number(value), ValueHandle::Number(next)];
        let result = assert_status_preserved(|| {
            run(realm.call_object(&method, ValueHandle::Undefined, &args))
        });
        assert_eq!(result.unwrap().raw(), Value::Boolean(accepted));
    }
}

/// Neither search evaluates a floating operand, even when comparing two numbers.
#[test]
fn array_search() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("numeric_keys_cases/search.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let method = run(realm.execute_owned_object(&program)).unwrap().unwrap();
    for strict in [false, true] {
        for (value, needle, found) in [
            (ValueHandle::Null, SIGNALING, false),
            (ValueHandle::Number(-0.0), 0.0, true),
            (ValueHandle::Number(1.0), SUBNORMAL, false),
            (ValueHandle::Number(f64::NAN), SIGNALING, !strict),
            (ValueHandle::Number(1.0), SIGNALING, false),
            (ValueHandle::Number(SUBNORMAL), SUBNORMAL, true),
        ] {
            let args = [
                value,
                ValueHandle::Number(needle),
                ValueHandle::Boolean(strict),
            ];
            let result = assert_status_preserved(|| {
                run(realm.call_object(&method, ValueHandle::Undefined, &args))
            });
            assert_eq!(result.unwrap().raw(), Value::Boolean(found));
        }
    }
}

/// Rebuilding a live index must preserve lookups without evaluating its keys.
#[test]
fn checkpoint_index() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("numeric_keys_cases/collection.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for (key, probe) in [
        (1.0, 1.0),
        (-0.0, 0.0),
        (SUBNORMAL, SUBNORMAL),
        (SIGNALING, f64::NAN),
    ] {
        let realm = Realm::new(&Local, &policy);
        let method = run(realm.execute_owned_object(&program)).unwrap().unwrap();
        let args = [ValueHandle::Number(key), ValueHandle::Boolean(true)];
        let added = run(realm.call_object(&method, ValueHandle::Undefined, &args));
        assert_eq!(added.unwrap().raw(), Value::Boolean(true));

        let mut out = Output::new(Encoding::Varint);
        let checkpoint = assert_status_preserved(|| realm.snapshot(&mut out)).unwrap();
        let copy = assert_status_preserved(|| {
            run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
        })
        .unwrap();
        let restored = copy
            .restored_object(checkpoint.object(method.key()).unwrap())
            .unwrap();
        for (instance, handle) in [(&realm, method), (&copy, restored)] {
            let args = [ValueHandle::Number(probe), ValueHandle::Boolean(false)];
            let result = assert_status_preserved(|| {
                run(instance.call_object(&handle, ValueHandle::Undefined, &args))
            });
            assert_eq!(result.unwrap().raw(), Value::Boolean(true));
        }
    }
}
