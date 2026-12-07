//! Abrupt statement completions through the public compiler and interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// An empty try result becomes undefined. Normal finalizers preserve the
/// preceding completion, while abrupt finalizers replace it.
#[test]
fn completions() {
    let policy = Policy::default();
    for (source, expected) in [
        ("9; try {} finally { 1 }", Value::Undefined),
        (
            "try { throw 1 } catch { 2 } finally { 3 }",
            Value::Number(2.0),
        ),
        (
            "A: { try { 7; break A; } finally { 1 } 9 }",
            Value::Number(7.0),
        ),
        (
            "A: do { try { throw 1 } finally { 8; continue A; } } while (false)",
            Value::Number(8.0),
        ),
        (
            "A: { try { 7; break A } finally { try { 8; break A } finally { 9 } } }",
            Value::Number(8.0),
        ),
        (
            "try { try { throw 1 } catch { throw 2 } finally { 3 } } catch { 4 }",
            Value::Number(4.0),
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            expected,
            "{source}"
        );
    }
}

/// A pending throw survives a normal finalizer and is superseded by
/// another throw. Neither finalizer re-enters its own handler.
#[test]
fn rethrow() {
    let policy = Policy::default();
    for (source, expected) in [
        ("try { throw 1 } finally { 2 }", Value::Number(1.0)),
        ("try { throw 1 } finally { throw 2 }", Value::Number(2.0)),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(value)) =
            run(Realm::new(&Local, &policy).execute(&program))
        else {
            panic!("{source}")
        };
        assert_eq!(value, expected);
    }
}

/// Re-enabling only fuel under the permissive preset makes exhaustion
/// terminal even if catch and finally could both replace a guest throw.
#[test]
fn exhaustion_is_terminal() {
    let mut policy = Policy::permissive();
    let source = format!(
        "try {{ {} }} catch {{ 2 }} finally {{ throw 3 }}",
        "1;".repeat(64)
    );
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    let result = run(Realm::new(&Local, &policy).execute(&program));
    assert!(matches!(
        result,
        Err(ExecutionError::Exception(Value::Number(3.0)))
    ));
    policy.set(Resource::Fuel, Limit::Finite(20));
    let result = run(Realm::new(&Local, &policy).execute(&program));
    assert!(matches!(
        result,
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
    ));
}
