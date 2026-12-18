//! Regular expression replacement through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let source = String::from(source);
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

/// The original matches survive recompilation during a callback.
/// Group identity, UTF-16 offsets and guest writes remain observable.
#[test]
fn frozen_pattern() {
    check(include_str!("cases/frozen_pattern.js"));
}

/// A guest exec may reuse an object, whose getters observe all calls
/// and later mutations. Backwards results still convert the replacer result.
#[test]
fn reused_object() {
    check(include_str!("cases/reused_object.js"));
}

/// A replacer's return conversion can enlarge a later row. Reusing
/// the argument window preserves holes and passes raw groups untouched.
#[test]
fn replacement_window_after_coercion() {
    check(include_str!("cases/replacement_window_after_coercion.js"));
}

/// Numbered and repeated named references convert each observed value
/// exactly once, even when a name's property changes between reads.
#[test]
fn effectful_template() {
    check(include_str!("cases/effectful_template.js"));
}

/// A backwards result still consumes each named read. Repeated numbered
/// captures, missing values and a conversion to 'undefined' stay distinct.
#[test]
fn overlapping_template_rows() {
    check(include_str!("cases/overlapping_template_rows.js"));
}

/// Many suspended guest replacements fit on a bounded native stack. A
/// stricter frame quota terminates the same verified code outside a catch.
#[test]
fn nested_calls() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = include_str!("cases/nested_calls.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(24));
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

/// Generic replacement reads flags once and advances by a full code point
/// for an empty match with Unicode sets, even when unicode is false.
#[test]
fn unicode_sets_advance() {
    check(include_str!("cases/unicode_sets_advance.js"));
}

/// Convert a subject once before exec or replacement. A Symbol causes
/// a guest error while a `BigInt` supplies the same string to all callbacks.
#[test]
fn converted_subjects() {
    check(include_str!("cases/converted_subjects.js"));
}

/// Aliasing the intrinsic source getter as flags must preserve the raw
/// string. `BigInt` conversions bypass overrides, and groups can be a string.
#[test]
fn aliased_flags() {
    check(include_str!("cases/aliased_flags.js"));
}

/// A slash outside a character class is a valid pattern character under v.
/// Its escaped source also protects both Unicode line separators.
#[test]
fn source_escapes() {
    check(include_str!("cases/source_escapes.js"));
}

/// Both replacement entry points collect all matches before the first
/// callback. Later callbacks preserve history written during conversion.
#[test]
fn history_during_callable_replacement() {
    check(include_str!("cases/history_during_callable_replacement.js"));
}
