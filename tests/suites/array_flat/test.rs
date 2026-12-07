#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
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

/// A species can return the receiver itself. Intercepted writes then
/// change the next parent read, but cannot extend its captured range.
#[test]
fn writes_are_visible_through_aliases() {
    check(
        r#"
        const inner = [4,5], root = [inner,9];
        let trace = '';
        const a = new Proxy(root, {
            has(t,k) { trace += 'h' + k; return k in t; },
            get(t,k,r) { trace += 'g' + k; return t[k]; },
            defineProperty(t,k,d) {
                trace += 'd' + k;
                if (!d.configurable || !d.enumerable || !d.writable) throw 1;
                Object.defineProperty(t,k,d); return true;
            },
            set() { throw 2; }
        });
        root.constructor = { [Symbol.species]: function(n) {
            trace += 'c' + n; return a;
        }};
        const result = Array.prototype.flat.call(a);
        result === a && root.length === 3 && root[0] === 4 &&
            root[1] === 5 && root[2] === 5 &&
            trace === 'glengthgconstructorc0h0g0d0d1h1g1d2';
        "#,
    );
}

/// Only root elements are mapped. Proxy length conversion precedes live
/// presence tests, and a successful `HasProperty` requires a fresh Get.
#[test]
fn mapped_child_intercepts_reads() {
    check(
        r#"
        let trace = '';
        const receiver = {}, root = [7];
        const child = new Proxy([], {
            has(t,k) {
                trace += 'h' + k;
                t[k] = 8;
                return k !== '1';
            },
            get(t,k,r) {
                trace += 'g' + k;
                if (r !== child) throw 1;
                if (k === 'length') return { valueOf() { trace += 'l'; return 3; } };
                return k === '0' ? t[k] : undefined;
            }
        });
        Reflect.has = Reflect.get = function() { throw 2; };
        const result = root.flatMap(function(x,i,a) {
            if (x !== 7 || i !== 0 || a !== root || this !== receiver) throw 3;
            trace += 'm';
            return child;
        }, receiver);
        trace === 'mglengthlh0g0h1h2g2' && result.length === 2 &&
            result[0] === 8 && (1 in result) && result[1] === undefined;
        "#,
    );
}

/// `IsArray` throws on a revoked proxy only at positive remaining depth.
/// No array brand check occurs on a leaf or before the mapper.
#[test]
fn revoked_elements() {
    check(
        r#"
        const p = Proxy.revocable([], {});
        p.revoke();
        const a = [p.proxy];
        let failures = 0;
        try { a.flat(); } catch(e) { if (e instanceof TypeError) failures++; }
        try { a.flatMap(x => x); } catch(e) { if (e instanceof TypeError) failures++; }
        failures === 2 && a.flat(0)[0] === p.proxy &&
            [a].flat()[0] === p.proxy && a.flatMap(x => [x])[0] === p.proxy;
        "#,
    );
}

/// Inner getters can fill a hole and extend the child. Only positions
/// inside the original child length count, even when a getter returns itself.
#[test]
fn flatten_once_after_callback() {
    check(
        r#"
        'use strict';
        const root = [,null], inner = new Array(3);
        Object.defineProperty(inner, '0', {get() {
            inner[2] = undefined;
            Object.defineProperty(inner, '3', {get() { throw 1; }});
            return this;
        }});
        let count = 0;
        const result = root.flatMap(function(value,i,obj) {
            if (this !== undefined || value !== null || i !== 1 || obj !== root)
                throw 2;
            count++;
            return inner;
        });
        count === 1 && result.length === 2 && result[0] === inner &&
            (1 in result) && result[1] === undefined;
        "#,
    );
}

/// Invalid mappers fail before species lookup. A rejected definition
/// terminates immediately and leaves earlier guest-visible effects intact.
#[test]
fn mapping_errors() {
    check(
        r#"
        let trace = '';
        const target = new Proxy({}, {defineProperty(t,k,d) {
            trace += 'd' + k; return k === '0';
        }});
        const root = [1,2,3];
        Object.defineProperty(root, 'constructor', {get() {
            trace += 's';
            return { [Symbol.species]: function(n) { trace += n; return target; }};
        }});
        Reflect.defineProperty = function() { throw 1; };
        try { root.flatMap(0); } catch(e) { if (e instanceof TypeError) trace += 'x'; }
        try { root.flatMap(x => { trace += 'm' + x; return x; }); }
        catch(e) { if (e instanceof TypeError) trace += 'y'; }
        const sealed = [1];
        sealed.constructor = { [Symbol.species]: function(n) {
            if (n !== 0) throw 2;
            return Object.preventExtensions({});
        }};
        try { sealed.flatMap(x => x); } catch(e) { if (e instanceof TypeError) trace += 'z'; }
        trace === 'xs0m1d0m2d1yz';
        "#,
    );
}

/// Generic strings are boxed once and read as UTF-16 code units. A typed
/// array species uses integer-indexed definitions and can run coercion hooks.
#[test]
fn exotic_indices() {
    check(
        r#"
        let first;
        const units = Array.prototype.flatMap.call('a\ud800', (x,i,o) => {
            if (i === 0) first = o;
            else if (first !== o) throw 1;
            return [x];
        });
        const target = new Uint8Array(2);
        const source = [{valueOf() { source[1] = 3; return 258; }}, 0];
        source.constructor = {[Symbol.species]: function() { return target; }};
        const result = source.flat();
        const copy = Array.prototype.flat.call(target);
        units.length === 2 && units[0] === 'a' && units[1] === '\ud800'
            && result === target && copy.length === 2 && copy[0] === 2 && copy[1] === 3;
        "#,
    );
}

/// Mapping can re-enter through a child getter while each parent window
/// is live. The native stack use is independent of guest call depth.
#[test]
fn nested_mapping() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                r#"
                function f(n) {
                    const child = [];
                    Object.defineProperty(child, '0', {
                        get() { return n === 0 ? 0 : 1 + f(n - 1); }
                    });
                    return [n].flatMap(() => child)[0];
                }
                f(60) === 60;
                "#,
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A resumed parent retains its full array-like length, even beyond the
/// Array length limit. The next getter can still end traversal abruptly.
#[test]
fn wide_parent_length() {
    check(
        r#"
        const marker = {};
        const source = {
            length: 4294967297.5,
            0: [42],
            get 1() { throw marker; }
        };
        let seen;
        try { Array.prototype.flat.call(source); } catch (e) { seen = e; }
        seen === marker;
    "#,
    );
}
