//! Boolean and Symbol operations through public compilation and execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Pristine, Realm, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    eval_value(realm, source).raw()
}

fn eval_value(realm: &Realm<'_, Local>, source: &str) -> ValueHandle {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute_value(&program)).unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// Registered keys persist across evaluations. Compiled code and a pristine
/// template can be shared without sharing mutable guest properties.
#[test]
fn symbol_keys_in_isolated_realms() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    let left = Realm::from_template(&Local, &policy, &template);
    let right = Realm::from_template(&Local, &policy, &template);
    let program = {
        let source = String::from(include_str!(
            "embedding_cases/symbol_keys_in_isolated_realms.js"
        ));
        run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap()
    };
    for realm in [&left, &right] {
        assert!(matches!(
            run(realm.execute(&program)).unwrap(),
            Value::Object(_)
        ));
    }
    drop(program);
    assert_eq!(
        eval(
            &left,
            include_str!("embedding_cases/symbol_keys_in_isolated_realms_2.js")
        ),
        Value::Number(2.0)
    );
    assert_eq!(
        eval(
            &left,
            include_str!("embedding_cases/symbol_keys_in_isolated_realms_3.js")
        ),
        Value::Undefined
    );
    assert_eq!(
        eval(
            &left,
            include_str!("embedding_cases/symbol_keys_in_isolated_realms_4.js")
        ),
        Value::Number(2.0)
    );
    assert_eq!(
        eval(
            &right,
            include_str!("embedding_cases/symbol_keys_in_isolated_realms_4.js")
        ),
        Value::Number(1.0)
    );
}

/// Prototype methods retain wrapper branding. Primitive descriptions and
/// registered keys preserve their exact UTF-16 code units.
#[test]
fn primitive_operations() {
    let realm = Realm::new(&Local, &Policy::default());
    for source in [
        include_str!("embedding_cases/primitive_operations.js"),
        include_str!("embedding_cases/primitive_operations_2.js"),
        include_str!("embedding_cases/primitive_operations_3.js"),
        include_str!("embedding_cases/primitive_operations_4.js"),
        include_str!("embedding_cases/primitive_operations_5.js"),
        include_str!("embedding_cases/primitive_operations_6.js"),
        include_str!("embedding_cases/primitive_operations_7.js"),
        include_str!("embedding_cases/primitive_operations_8.js"),
    ] {
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let ValueHandle::String(id) = eval_value(
        &realm,
        include_str!("embedding_cases/primitive_operations_9.js"),
    ) else {
        panic!("expected text")
    };
    realm
        .with_string(id, |text| {
            assert_eq!(text, [83, 121, 109, 98, 111, 108, 40, 0xd800, 41])
        })
        .unwrap();
}

/// A primitive `BigInt` keeps every digit despite guest edits to its prototype.
/// Registry lookup must see symbols installed during key conversion.
#[test]
fn bigint_descriptions_and_registry_reentry() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let source = include_str!("embedding_cases/bigint_descriptions_and_registry_reentry.js");
        let realm = Realm::from_template(&Local, &policy, &template);
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Invalid inputs report intrinsic guest exceptions, and the realm remains
/// usable after each throw.
#[test]
fn invalid_symbol_operations() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("embedding_cases/invalid_symbol_operations.js"),
        include_str!("embedding_cases/invalid_symbol_operations_2.js"),
        include_str!("embedding_cases/invalid_symbol_operations_3.js"),
        include_str!("embedding_cases/invalid_symbol_operations_4.js"),
        include_str!("embedding_cases/invalid_symbol_operations_5.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(thrown)) = run(realm.execute(&program)) else {
            panic!("expected a thrown value for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    }
    assert_eq!(
        eval(
            &realm,
            include_str!("embedding_cases/invalid_symbol_operations_6.js")
        ),
        Value::Boolean(false)
    );
}

/// A queued reaction, a boxed key and a closure keep the same unique symbol
/// across restore. The registry key with the same description stays distinct.
#[test]
fn restored_symbol_keys() {
    let source = include_str!("embedding_cases/restored_symbol_keys.js");
    let policy = Policy::default();
    let original = Realm::new(&Local, &policy);
    assert_eq!(eval(&original, source), Value::Boolean(true));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut encoded = Output::new(encoding);
        let checkpoint = original.snapshot(&mut encoded).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut encoded.input(),
        ))
        .unwrap();
        assert_eq!(
            eval(
                &restored,
                include_str!("embedding_cases/restored_symbol_keys_2.js")
            ),
            Value::Boolean(true)
        );
        assert!(run(restored.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &restored,
                include_str!("embedding_cases/restored_symbol_keys_3.js")
            ),
            Value::Boolean(true)
        );
        assert!(!run(restored.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &original,
                include_str!("embedding_cases/restored_symbol_keys_2.js")
            ),
            Value::Boolean(true)
        );
    }
    assert!(run(original.run_next_job()).unwrap());
    assert_eq!(
        eval(
            &original,
            include_str!("embedding_cases/restored_symbol_keys_3.js")
        ),
        Value::Boolean(true)
    );
}

/// Discarding the result of `Symbol.for` still runs `ToString` on its key.
/// Returning a symbol from that hook throws after the observable effect.
#[test]
fn discarded_registry_lookup() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("embedding_cases/discarded_registry_lookup.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A symbol's description does not determine its registry membership or
/// eligibility as a weak key, even when it names a well-known symbol.
#[test]
fn restored_registry_membership() {
    let policy = Policy::default();
    let original = Realm::new(&Local, &policy);
    eval(
        &original,
        include_str!("embedding_cases/restored_registry_membership.js"),
    );
    let check = include_str!("embedding_cases/restored_registry_membership_check.js");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(encoding);
        let checkpoint = original.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        assert_eq!(eval(&restored, check), Value::Boolean(true));
    }
    assert_eq!(eval(&original, check), Value::Boolean(true));
}

/// Registering fresh property names fits the default fuel budget even
/// when many unrelated heap entries predate each name.
#[test]
fn many_registered_names() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("embedding_cases/many_registered_names.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}
