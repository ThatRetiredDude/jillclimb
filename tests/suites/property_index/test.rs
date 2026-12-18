//! Chronological property lookup and regeneration in independent realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;

use jillclimb::{CompileOptions, ExecutionError, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Interleaved writes, older keys and symbols break up ordered runs. Reads
/// across those boundaries preserve deletions, inherited keys and aliases.
#[test]
fn interleaved_runs() {
    let policy = Policy::default();
    let source = include_str!("cases/interleaved_runs.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Permuted indexed writes, ordered reads and validation of the resulting
/// graph fit the default budgets. Both restores retain the same lookup costs.
#[test]
fn permuted_indices() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        include_str!("cases/permuted_indices.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        include_str!("cases/permuted_indices_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    let inputs = [Encoding::Fixed, Encoding::Varint].map(|encoding| {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        (output, checkpoint)
    });
    let evaluate = |instance: &Realm<'_, Local>| {
        assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        let mut output = Output::new(Encoding::Varint);
        let state = instance.snapshot(&mut output).unwrap();
        (output, state.budget().used(Resource::Fuel))
    };
    let (expected, fuel) = evaluate(&realm);
    for (bytes, checkpoint) in inputs {
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut bytes.input(),
        ))
        .unwrap();
        let (actual, used) = evaluate(&restored);
        assert_eq!(used, fuel);
        assert_eq!(actual.bytes(), expected.bytes());
    }
}

/// Failed declaration batches leave the previous global property and aliases
/// intact. A committed replacement keeps its position in the key list.
#[test]
fn global_aliases() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    execute(include_str!("cases/global_aliases.js")).unwrap();
    assert!(matches!(
        execute(include_str!("cases/global_aliases_2.js")),
        Err(ExecutionError::Exception(_))
    ));
    assert_eq!(
        execute(include_str!("cases/global_aliases_3.js")).unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(
        execute(include_str!("cases/global_aliases_4.js")).unwrap(),
        Value::Boolean(true)
    );
}

/// A mapped read observes the current parameter. Deletion, an intervening
/// getter and a later data property cannot revive the detached mapping.
#[test]
fn mapped_receiver() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("cases/mapped_receiver.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Large strict declarations and later escaped references resolve to the
/// same global bindings under the default policy.
#[test]
fn supplementary_names() {
    let policy = Policy::default();
    let mut source = String::from(include_str!("cases/supplementary_names.js"));
    for i in 0..4608 {
        source.push_str("var ");
        source.push(char::from_u32(0x20000 + (i * 787) % 4608).unwrap());
        source.push_str(";\n");
    }
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&program)).unwrap();
    let program = run(compile(
        &Local,
        include_str!("cases/supplementary_names_2.raw.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A gap larger than any link and a colliding symbol and string must
/// preserve older keys, deleted keys and enumeration order on restore.
#[test]
fn sparse_history_with_colliding_keys() {
    let policy = Policy::default();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let before = script(include_str!("cases/sparse_history_with_colliding_keys.js"));
    let Value::Symbol(symbol) = run(pin!(realm.execute(&before))).unwrap() else {
        panic!("expected a symbol")
    };
    // Single-code-unit strings carry their code unit in the low bits.
    // Choose the key with the same hash input as the symbol.
    let unit = !symbol.index() & u32::from(u16::MAX);
    let collision = script(&format!(
        include_str!("cases/sparse_history_with_colliding_keys.js.in"),
        unit = unit
    ));
    let Value::String(key) = run(pin!(realm.execute(&collision))).unwrap() else {
        panic!("expected a string")
    };
    assert_eq!(key.index(), !symbol.index());
    let arrange = script(include_str!(
        "cases/sparse_history_with_colliding_keys_2.js"
    ));
    assert_eq!(
        run(pin!(realm.execute(&arrange))).unwrap(),
        Value::Boolean(true)
    );
    let later = script(include_str!(
        "cases/sparse_history_with_colliding_keys_3.js"
    ));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut bytes = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut bytes).unwrap();
        let restored = run(pin!(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut bytes.input()
        )))
        .unwrap();
        assert_eq!(
            run(pin!(restored.execute(&later))).unwrap(),
            Value::Boolean(true)
        );
    }
    assert_eq!(
        run(pin!(realm.execute(&later))).unwrap(),
        Value::Boolean(true)
    );
}

/// Filling a long ordinary array, copying it into a typed array and
/// reading the original elements must fit the default fuel budget.
#[test]
fn typed_copy_of_a_long_array() {
    let policy = Policy::default();
    let program = run(pin!(compile(
        &Local,
        include_str!("cases/typed_copy_of_a_long_array.js"),
        CompileOptions::default(),
        &policy,
    )))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(
        run(pin!(realm.execute(&program))).unwrap(),
        Value::Boolean(true)
    );
}
