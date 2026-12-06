#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Zero depth still skips outer holes, and only arrays are flattened.
/// Positive fractional depth truncates and undefined defaults to one.
#[test]
fn depths_and_holes() {
    check(
        r#"
        const item = { length: 2, 0: 'x' };
        item[Symbol.isConcatSpreadable] = true;
        const deep = [3];
        const nested = [2, deep];
        nested[Symbol.isConcatSpreadable] = false;
        nested.length = 3;
        const a = new Array(4);
        a[1] = nested;
        a[3] = item;
        const zero = a.flat(-1);
        const one = a.flat(undefined);
        const frac = a.flat(1.9);
        const all = a.flat(Infinity);
        zero.length === 2 && zero[0] === nested && zero[1] === item
        && one.length === 3 && one[0] === 2 && one[1] === deep && one[2] === item
        && frac.length === 3 && frac[1] === deep && all.length === 3 && all[1] === 3;
    "#,
    );
}

/// The outer length precedes depth coercion. An inherited getter can
/// change the values that are read when traversal returns to its parent.
#[test]
fn live_parent() {
    check(
        r#"
        let order = 0;
        const p = { get length() { order = 1; return 2; }, get 0() {
            order = order * 10 + 3;
            this[1] = 5;
            const nested = [0, 1];
            Object.defineProperty(nested, '0', {get: function() {
                order = order * 10 + 4;
                nested[1] = 9;
                a[1] = 7;
                return [2, 3];
            }});
            return nested;
        }};
        const a = Object.create(p);
        const depth = { valueOf: function() {
            order = order * 10 + 2;
            return 2;
        }};
        const t = Array.prototype.flat.call(a, depth);
        order === 1234 && t.length === 4 && t[0] === 2 && t[1] === 3
            && t[2] === 9 && t[3] === 7;
    "#,
    );
}

/// A custom species target sees only own data definitions. Nested
/// arrays never need a constructor, and no result length is assigned.
#[test]
fn species_once() {
    check(
        r#"
        const t = { set 0(x) {throw 1;}, set length(n) {throw 2;} };
        let calls = 0;
        const x = [1,2];
        Object.defineProperty(x,'constructor',{get: function(){throw 3;}});
        const a = [x, x];
        a.constructor = {};
        a.constructor[Symbol.species] = function(n) {
            if (n !== 0) throw 4;
            calls++; return t;
        };
        a.flat() === t && t[0] === 1 && t[3] === 2 && calls === 1;
    "#,
    );
}

/// Nested throws preserve earlier visible writes to a chosen target.
/// Invalid depth conversion precedes construction even on empty input.
#[test]
fn guest_errors() {
    check(
        r#"
        const marker = {}, target = {};
        let failed = 0;
        const bad = [];
        Object.defineProperty(bad, '0', {get: function(){throw marker;}});
        const a = [8, [bad]];
        a.constructor = {};
        a.constructor[Symbol.species] = function(){return target;};
        try { a.flat(2); } catch(e) { if (e === marker) failed++; }
        const empty = [];
        Object.defineProperty(empty, 'constructor', {get: function(){ throw marker; }});
        try { empty.flat(1n); } catch(e) { if (e instanceof TypeError) failed++; }
        failed === 2 && target[0] === 8 && !(1 in target) && [1].flat()[0] === 1;
    "#,
    );
}

/// The metered work window holds thousands of parent cursors on a
/// small native stack. Guest catch cannot intercept fuel exhaustion.
#[test]
fn deep_and_cyclic() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                r#"
            const a = [];
            a[0] = a;
            const result = a.flat(4000);
            result !== a && result.length === 1 && result[0] === a;
        "#,
            );
            let mut limited = Policy::permissive();
            limited.set(Resource::Fuel, Limit::Finite(1_000_000));
            let source = r#"
            const a = [];
            a[0] = a;
            try { a.flat(Infinity); } catch(e) { 42; }
        "#;
            let program =
                run(compile(&Local, source, CompileOptions::default(), &limited)).unwrap();
            let result = run(Realm::new(&Local, &limited).execute(&program));
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
