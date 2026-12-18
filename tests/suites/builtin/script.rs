//! Observable callback effects through public script execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// Nested native conversions retain the original arguments. Both realms
/// look up the same registry key and evaluate the search offset last.
#[test]
fn nested_calls() {
    let policy = Policy::default();
    let source = include_str!("script_cases/nested_calls.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A guest throw leaves the outer callback once and preserves identity
/// across array iteration, string conversion and native exception unwinding.
#[test]
fn nested_throw() {
    let policy = Policy::default();
    let source = include_str!("script_cases/nested_throw.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The original `Symbol.hasInstance` method skips the bound receiver's
/// override and delegates to its target after evaluating forwarded arguments.
#[test]
fn forwarded_instance() {
    let policy = Policy::default();
    let source = include_str!("script_cases/forwarded_instance.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Bound comparators and format functions retain their brands across
/// nested calls with unrelated receivers.
#[test]
fn mixed_intl_callbacks() {
    let policy = Policy::default();
    let source = include_str!("script_cases/mixed_intl_callbacks.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Alternating cached and ordinary Intl calls keep separate continuations
/// on the guest stack and cannot catch a frame quota.
#[test]
fn nested_names() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("script_cases/nested_names.js");
            let policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for policy in [policy, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(24));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Fresh regular expression instances preserve captures, update the
/// global match position and reset it after an unsuccessful match.
#[test]
fn regexp_state() {
    let policy = Policy::default();
    let source = include_str!("script_cases/regexp_state.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Locale option getters and Boolean prototype access both run guest
/// code with the original receiver and resume the correct native frame.
#[test]
fn constructor_getters() {
    let policy = Policy::default();
    let source = include_str!("script_cases/constructor_getters.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A derived Segmenter reads its prototype before locales, options,
/// input and index. An index inside a surrogate pair names the whole segment.
#[test]
fn segmenter_callbacks() {
    let policy = Policy::default();
    let source = include_str!("script_cases/segmenter_callbacks.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Nested index conversions consume metered guest frames. A guest catch
/// cannot turn exhaustion into a normal result.
#[test]
fn nested_indices() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("script_cases/nested_indices.js");
            let policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for policy in [policy, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(24));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// setUTCMonth captures the previous time before converting the month.
/// The generic toJSON then gets and calls toISOString on its receiver.
#[test]
fn date_callbacks() {
    let policy = Policy::default();
    let source = include_str!("script_cases/date_callbacks.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}
