//! `RegExp` symbol methods reached through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// Intrinsic hooks select and collect matches, preserve search state and
/// apply substitutions and captured separators through real guest calls.
#[test]
fn symbol_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = include_str!("script_cases/symbol_methods.js");
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A replacement of 2^32 code units fails before reserving its output.
/// Native and observable exec both retain their completed match effects.
#[test]
fn unrepresentable_replacement() {
    let policy = Policy::permissive();
    let script = include_str!("script_cases/unrepresentable_replacement.js");
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Property escapes, identifiers, normalization and casing share Unicode 17.
#[test]
fn unicode_data_version() {
    let policy = Policy::default();
    let script = include_str!("script_cases/unicode_data_version.js");
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Both surrogate units select the same character for Unicode assertions.
/// Global search advances by that character. Unicode sets fold both
/// property escapes and single-character string alternatives before negation.
#[test]
fn unicode_assertions_and_folded_properties() {
    let script = include_str!("script_cases/unicode_assertions_and_folded_properties.js");
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A global iterator copies `lastIndex` once, advances by whole Unicode
/// characters after empty matches and remains done on subsequent calls.
#[test]
fn lazy_matches() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = include_str!("script_cases/lazy_matches.js");
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Pattern getters, source and flags conversions and a later compile
/// observe guest code in order. Each creation keeps its own matcher.
#[test]
fn guest_constructor_and_compile() {
    let script = include_str!("script_cases/guest_constructor_and_compile.js");
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A custom exec receives a converted string. A guest exception bypasses
/// remaining operations, and a primitive match result raises a type error.
#[test]
fn guest_exec() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = include_str!("script_cases/guest_exec.js");
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The intrinsic flags getter and stringifier must reflect overrides.
#[test]
fn guest_flag_and_source_getters() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = include_str!("script_cases/guest_flag_and_source_getters.js");
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested guest overrides share the metered frame stack. Exhaustion
/// remains terminal inside guest catch, even from the permissive preset.
#[test]
fn nested_guest_exec() {
    let script = include_str!("script_cases/nested_guest_exec.js");
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(20));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A flags getter may recompile the matcher. Formatting uses the old
/// escaped source and the new flags value, including protected `BigInt` text.
#[test]
fn stringification_preserves_observed_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let source = include_str!("script_cases/stringification_preserves_observed_source.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Allocating the derived instance consults its prototype before either
/// string conversion. Replacing the global binding preserves the brand.
#[test]
fn derived_order() {
    let script = include_str!("script_cases/derived_order.js");
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
