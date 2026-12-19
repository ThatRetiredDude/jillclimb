//! Observe JSON guest effects through compilation and asynchronous execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn evaluate(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    run(Realm::new(&Local, &policy).execute(&program)).unwrap()
}

/// Only finite numbers have JSON spellings, even after a guest callback.
#[test]
fn numeric_scalars() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/numeric_scalars.js")),
        Value::Boolean(true)
    );
}

/// JSON syntax messages count consumed bytes including supplementary
/// characters and isolated surrogates. Cycles report a distinct `TypeError`.
#[test]
fn diagnostics() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/diagnostics.js")),
        Value::Boolean(true)
    );
}

/// Revivers see the last source for duplicate names and the holder's live
/// values. Source text is omitted when the value no longer matches.
#[test]
fn live_reviver() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/live_reviver.js")),
        Value::Boolean(true)
    );
}

/// A toJSON method precedes the replacer, which receives the original
/// holder even after an inner callable replacer has used the same workspace.
#[test]
fn nested_serialization() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/nested_serialization.js")),
        Value::Boolean(true)
    );
}

/// Throws crossing both native continuations preserve their identity and
/// release the records retained by the outer call before the next call.
#[test]
fn throw_and_retry() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/throw_and_retry.js")),
        Value::Boolean(true)
    );
}

/// Parsing converts a large primitive integer to a rounded number while
/// the reviver and raw JSON retain its original, exact decimal digits.
#[test]
fn integer_inputs() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/integer_inputs.js")),
        Value::Boolean(true)
    );
}

/// An unhandled `BigInt` is a type error. A guest `toJSON` hook can return
/// explicitly constructed raw JSON without losing integer precision.
#[test]
fn bigint_hook() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/bigint_hook.js")),
        Value::Boolean(true)
    );
}

/// Wrapper hooks returning `BigInt` select string or number conversion
/// according to the position in the serialization algorithm.
#[test]
fn wrapper_integer_spellings() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/wrapper_integer_spellings.js")),
        Value::Boolean(true)
    );
}

/// Nested JSON calls exhaust a finite frame quota outside guest catch.
/// The same program runs on a small native stack with that quota disabled.
#[test]
fn frame_budget() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = String::from(include_str!("embedding_cases/frame_budget.js"));
            let program =
                run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
            drop(source);
            let trusted = Realm::new(&Local, &policy);
            assert_eq!(
                run(trusted.execute(&program)).unwrap(),
                Value::Boolean(true)
            );
            let mut restricted = Policy::permissive();
            restricted.set(Resource::Frames, Limit::Finite(8));
            let limited = Realm::new(&Local, &restricted);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Sort windows survive nested JSON work, then unwind on a throw and
/// leave the original array available for a complete retry.
#[test]
fn work_windows() {
    let source = include_str!("embedding_cases/work_windows.js");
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

/// Revoked arrays fail at the first array identity check. Callability
/// takes precedence over that check when classifying a replacer.
#[test]
fn revoked_containers() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/revoked_containers.js")),
        Value::Boolean(true)
    );
}

/// Record all proxy descriptors before the first live value. Nested
/// throws preserve the active list and replacements of Reflect are ignored.
#[test]
fn proxy_enumeration_and_reentry() {
    assert_eq!(
        evaluate(include_str!(
            "embedding_cases/proxy_enumeration_and_reentry.js"
        )),
        Value::Boolean(true)
    );
}

/// A proxy inserted by an earlier reviver sees real define and delete
/// traps. A false result does not throw, and a new path has no source.
#[test]
fn proxy_reviver_effects() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/proxy_reviver_effects.js")),
        Value::Boolean(true)
    );
}

/// Array proxies coerce length once. Revoking the list during spacing
/// leaves the already collected names in force.
#[test]
fn proxy_array_length_and_spacing() {
    assert_eq!(
        evaluate(include_str!(
            "embedding_cases/proxy_array_length_and_spacing.js"
        )),
        Value::Boolean(true)
    );
}

/// Integer-indexed and named keys are captured together. After a
/// resize the replacer still sees each key but reads the new bounds.
#[test]
fn typed_array_key_order_and_resize() {
    assert_eq!(
        evaluate(include_str!(
            "embedding_cases/typed_array_key_order_and_resize.js"
        )),
        Value::Boolean(true)
    );
}

/// Deleting an injected typed element fails silently. Defining the
/// next one coerces its value and updates aliases of the same buffer.
#[test]
fn revive_typed_elements() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/revive_typed_elements.js")),
        Value::Boolean(true)
    );
}

/// Catching a nested serializer's throw preserves the outer reviver's records.
/// Duplicates keep the last spelling. A new ancestor or zero sign drops the source.
#[test]
fn reviver_source_after_inner_throw() {
    assert_eq!(
        evaluate(include_str!(
            "embedding_cases/reviver_source_after_inner_throw.js"
        )),
        Value::Boolean(true)
    );
}

/// Equal duplicate values retain the last source token. A reviver writing
/// through a proxy propagates a typed element's conversion error.
#[test]
fn reviver_typed_proxy() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/reviver_typed_proxy.js")),
        Value::Boolean(true)
    );
}

/// The last spelling of a duplicate survives even when both decimals round
/// to the same Number. The reviver can recover its exact integer from source.
#[test]
fn duplicate_after_rounding() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/duplicate_after_rounding.js")),
        Value::Boolean(true)
    );
}

/// Replacer names use string conversion even when the corresponding
/// numeric values must serialize as null. An empty list omits all names.
#[test]
fn numeric_names_and_values() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/numeric_names_and_values.js")),
        Value::Boolean(true)
    );
}

/// A numeric replacer can name a virtual property. Its one string key
/// must reach both the proxy trap and the nested toJSON method.
#[test]
fn numeric_replacer_key() {
    assert_eq!(
        evaluate(include_str!("embedding_cases/numeric_replacer_key.js")),
        Value::Boolean(true)
    );
}
