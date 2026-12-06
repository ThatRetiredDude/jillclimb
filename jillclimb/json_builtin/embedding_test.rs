//! Observe JSON guest effects through compilation and asynchronous execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn evaluate(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    run(Realm::new(&Local, &policy).execute(&program)).unwrap()
}

/// Revivers see the last source for duplicate names and the holder's live
/// values. Source text is omitted when the value no longer matches.
#[test]
fn live_reviver() {
    assert_eq!(
        evaluate(
            r#"
            let order = 0;
            const text = {toString: function() {
                order = 1;
                return '{"x":1,"y":2,"x":1e2}';
            }};
            const obj = JSON.parse(text, function(k, v, ctx) {
                if (k === 'x') {
                    order = order * 10 + 2;
                    if (v !== 100 || ctx.source !== '1e2') throw 1;
                    this.y = 3;
                    return JSON.parse(JSON.stringify([v]))[0];
                }
                if (ctx.source !== undefined) throw 2;
                if (k === 'y') {
                    order = order * 10 + 3;
                    if (v !== 3) throw 3;
                    return undefined;
                }
                order = order * 10 + 4;
                return v;
            });
            order === 1234 && obj.x === 100 && !('y' in obj);
        "#
        ),
        Value::Boolean(true)
    );
}

/// A toJSON method precedes the replacer, which receives the original
/// holder even after an inner callable replacer has used the same workspace.
#[test]
fn nested_serialization() {
    assert_eq!(
        evaluate(
            r#"
            let order = 0;
            const value = {toJSON: function(k) {
                if (k !== 'a' || this !== value) throw 1;
                order = order * 10 + 2;
                return 7;
            }};
            const root = {a: value};
            const text = JSON.stringify(root, function(k, v) {
                if (k === '') {
                    if (this[''] !== root) throw 2;
                    order = 1;
                    return v;
                }
                if (this !== root || this.a !== value) throw 3;
                order = order * 10 + 3;
                return JSON.rawJSON(JSON.stringify(v, function(k, n) {
                    order = order * 10 + 4;
                    return n + 1;
                }));
            });
            text === '{"a":8}' && order === 1234;
        "#
        ),
        Value::Boolean(true)
    );
}

/// Throws crossing both native continuations preserve their identity and
/// release the records retained by the outer call before the next call.
#[test]
fn throw_and_retry() {
    assert_eq!(
        evaluate(
            r#"
            const sentinel = {};
            try {
                JSON.stringify([0], function(k,v) {
                    if (k === '0') JSON.parse('1', function() { throw sentinel; });
                    return v;
                });
                throw 99;
            } catch (e) {
                if (e !== sentinel) throw 98;
            }
            JSON.stringify(JSON.parse('[1]'), function(k,v) {return v;}) === '[1]';
        "#
        ),
        Value::Boolean(true)
    );
}

/// Parsing converts a large primitive integer to a rounded number while
/// the reviver and raw JSON retain its original, exact decimal digits.
#[test]
fn integer_inputs() {
    assert_eq!(
        evaluate(
            r#"
            const n = -18446744073709551617n;
            const text = '-18446744073709551617';
            const source = JSON.parse(n, (k,v,c) => c.source);
            if (JSON.parse(n) !== JSON.parse(text)) throw 1;
            if (source !== text) throw 2;
            const raw = JSON.rawJSON({ toString: () => n });
            JSON.isRawJSON(raw) && raw.rawJSON === text && JSON.stringify(raw) === text;
        "#
        ),
        Value::Boolean(true)
    );
}

/// An unhandled `BigInt` is a type error. A guest `toJSON` hook can return
/// explicitly constructed raw JSON without losing integer precision.
#[test]
fn bigint_hook() {
    assert_eq!(
        evaluate(
            r#"
            const n = 9007199254740993n;
            let caught = false;
            try { JSON.stringify(n); }
            catch (e) { caught = e instanceof TypeError; }
            BigInt.prototype.toJSON = function(k) {
                'use strict';
                if (k !== 'n' || this !== n) throw 1;
                return JSON.rawJSON(this);
            };
            JSON.stringify({n:n}) === '{"n":9007199254740993}' && caught;
        "#
        ),
        Value::Boolean(true)
    );
}

/// Wrapper hooks returning `BigInt` select string or number conversion
/// according to the position in the serialization algorithm.
#[test]
fn wrapper_integer_spellings() {
    assert_eq!(
        evaluate(
            r#"
            const box = new String('value');
            box.toString = () => 9007199254740993n;
            if (JSON.stringify(box) !== '"9007199254740993"') throw 1;
            const obj = {'9007199254740993':2,other:3};
            if (JSON.stringify(obj, [box,box], box) !== '{\n9007199254"9007199254740993": 2\n}') throw 2;
            const number = new Number(0);
            number.valueOf = () => 9007199254740993n;
            let typed = false;
            try { JSON.stringify(null, null, number); }
            catch (e) { typed = e instanceof TypeError; }
            typed;
        "#
        ),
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
            let source = String::from(
                r#"
                function next(k, n) {
                    if (n > 0) JSON.stringify(n - 1, next);
                    return n;
                }
                let text;
                try { text = JSON.stringify(600, next); }
                catch (e) { text = 'caught'; }
                text === '600';
            "#,
            );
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
    let source = r#"
        const a = [3, 1, 2];
        const sentinel = {};
        function comparator(x,y) {
            return JSON.parse('1', function(k, v) {
                return [4, 2].sort(function(a,b) { return a - b; })[0] - v;
            }) * (x - y);
        }
        try {
            JSON.stringify(a, function() {
                a.sort(function() {
                    JSON.parse('1', function() { throw sentinel; });
                });
            });
            throw 99;
        } catch (e) {
            if (e !== sentinel || a[0] !== 3) throw 98;
        }
        JSON.stringify({a:a}, function(k,v) {
            if (k === 'a') return v.sort(comparator);
            return v;
        }) === '{"a":[1,2,3]}';
    "#;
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
