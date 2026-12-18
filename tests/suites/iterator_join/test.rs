//! Exercise iterator joins through the public compiler and interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Missing separators become a comma. Only nullish source elements
/// disappear, and UTF-16 code units, including lone surrogates, survive.
#[test]
fn primitive_spellings() {
    check(include_str!("cases/primitive_spellings.js"));
}

/// Convert the separator before reading next and each value before the
/// next step. Cache the method and never read the final value or return.
#[test]
fn observable_order() {
    check(include_str!("cases/observable_order.js"));
}

/// Conversion failures close once even before next is acquired.
/// A close error cannot replace the original abrupt completion.
#[test]
fn conversion_failures() {
    check(include_str!("cases/conversion_failures.js"));
}

/// An error in acquisition, stepping or an iterator result getter
/// propagates directly without reading the return method.
#[test]
fn step_failures() {
    check(include_str!("cases/step_failures.js"));
}

/// Recursive guest conversions use VM frames. A single enabled quota
/// remains terminal through the iterator even under the permissive preset.
#[test]
fn nested_joins() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_joins.js");
            check(source);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(12));
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Each separator contributes to the output reservation. An oversized
/// result must exhaust the host's memory limit outside guest catch.
#[test]
fn result_memory_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    for (separator, succeeds) in [("'.'", true), ("sep", false)] {
        let source = format!(
            include_str!("cases/result_memory_limit.js.in"),
            separator = separator
        );
        let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let limited = Realm::new(&Local, &policy);
        if succeeds {
            assert_eq!(run(limited.execute(&code)).unwrap(), Value::Boolean(true));
        } else {
            assert!(jillclimb_host::poll(limited.execute(&code)).is_pending());
            let full = Realm::new(&Local, &Policy::permissive());
            assert_eq!(run(full.execute(&code)).unwrap(), Value::Boolean(true));
        }
    }
}
