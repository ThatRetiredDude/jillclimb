//! Abrupt statement completions through the public compiler and interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Limit, Policy, Realm, Resource, Value, compile,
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

/// An empty catch resets the statement result in script and eval. Function
/// epilogues discard it, but pattern effects and abrupt finalizers still run.
#[test]
fn required_try_completions() {
    for (source, expected) in [
        ("42; try { throw 7 } catch {}", Value::Undefined),
        ("42; try { throw 7 } catch (x) {}", Value::Undefined),
        (
            "function f() { return eval('42; try { throw 7 } catch (x) {}') } f()",
            Value::Undefined,
        ),
        (
            "let n = 0; function f() {
                try { throw {} } catch ({x = ++n}) { x } finally { n *= 3 }
             }
             f() === undefined && n === 3",
            Value::Boolean(true),
        ),
        (
            "function f() { try { return 9 } finally { try { throw 7 } catch { return } } }
             f()",
            Value::Undefined,
        ),
        (
            "let n = 0; function f() {
                try { throw { get x() { throw 11 } } } catch ({x}) { return -1 }
                finally { ++n }
             }
             try { f() } catch (e) { e + n }",
            Value::Number(12.0),
        ),
    ] {
        let policy = Policy::default();
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            expected,
            "{source}"
        );
    }
}

/// Discarded catch completions must leave enough fuel for a long strict
/// tail transfer. Its return carries the terminal mutation through the chain.
#[test]
fn deep_catch_tail_return() {
    let source = "'use strict';
        let exits = 0;
        const result = (function f(n) {
            if (n === 2) return n + ++exits;
            try { throw 7 } catch (err) { return f(n - 3) }
        })(300002);
        result === 3 && exits === 1";
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    policy.set(Resource::MemoryBytes, Limit::Finite(2 * 1024 * 1024));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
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

/// No catch or finally clause can replace a pause for more fuel.
#[test]
fn fuel_suspension_does_not_unwind() {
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
    assert!(jillclimb_host::poll(Realm::new(&Local, &policy).execute(&program)).is_pending());
}
