//! Observe JSON guest effects through compilation and asynchronous execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn evaluate(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    run(Realm::new(&Local, &policy).execute(&program)).unwrap()
}

/// JSON syntax messages count consumed bytes including supplementary
/// characters and isolated surrogates. Cycles report a distinct `TypeError`.
#[test]
fn diagnostics() {
    assert_eq!(
        evaluate(
            r#"
        function offset(source, expected) {
            try { JSON.parse(source); }
            catch (e) {
                return e instanceof SyntaxError && e.message === 'invalid json (at offset ' + expected + ')';
            }
            return false;
        }
        var obj = {}, cyclic = false;
        obj.self = obj;
        try { JSON.stringify(obj); }
        catch (e) { cyclic = e instanceof TypeError && /cyclic/i.test(e.message); }
        cyclic && offset('', 0) && offset('"🐛" x', 7) && offset('["\ud800";]', 7)
    "#
        ),
        Value::Boolean(true)
    );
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

/// Revoked arrays fail at the first array identity check. Callability
/// takes precedence over that check when classifying a replacer.
#[test]
fn revoked_containers() {
    assert_eq!(
        evaluate(
            r#"
            const closed = Proxy.revocable([], {});
            const open = new Proxy(closed.proxy, {});
            closed.revoke();
            let trace = "";
            const space = new Number(0);
            space.valueOf = function() { trace += "S"; return 0; };
            try { JSON.stringify(null, open, space); }
            catch (e) { if (!(e instanceof TypeError)) throw e; trace += "K"; }
            try {
                JSON.parse('[1,2]', function(k, v) {
                    trace += k;
                    this[1] = open;
                    return v;
                });
            } catch (e) { if (!(e instanceof TypeError)) throw e; trace += "P"; }
            const fn = Proxy.revocable(function(){}, {});
            fn.revoke();
            try { JSON.stringify(null, fn.proxy, space); }
            catch (e) { if (!(e instanceof TypeError)) throw e; trace += "F"; }
            trace === "K0PSF" && JSON.stringify([3]) === "[3]";
            "#
        ),
        Value::Boolean(true)
    );
}

/// Record all proxy descriptors before the first live value. Nested
/// throws preserve the active list and replacements of Reflect are ignored.
#[test]
fn proxy_enumeration_and_reentry() {
    assert_eq!(
        evaluate(
            r#"
            let log = "";
            const marker = {};
            const nested = new Proxy({}, {
                ownKeys() { return ["x"]; },
                getOwnPropertyDescriptor() { throw marker; }
            });
            const proxy = new Proxy({}, {
                ownKeys() { log += "K"; return ["2", Symbol(), "skip", "1"]; },
                getOwnPropertyDescriptor(target, key) {
                    log += "D" + key;
                    if (key === "2") {
                        try { JSON.stringify(nested); }
                        catch (e) { if (e !== marker) throw e; log += "!"; }
                    }
                    return {configurable: true, enumerable: key !== "skip", value: -1};
                },
                get(target, key, receiver) {
                    if (receiver !== wrapper) throw 1;
                    log += "G" + key;
                    if (key === "toJSON") return;
                    return key + "!";
                }
            });
            const wrapper = new Proxy(proxy, {});
            function poison() { throw 2; }
            Reflect.ownKeys = poison;
            Reflect.getOwnPropertyDescriptor = poison;
            Reflect.get = poison;
            JSON.stringify({obj:wrapper}) === '{"obj":{"2":"2!","1":"1!"}}' &&
                log === "GtoJSONKD2!DskipD1G2G1";
        "#
        ),
        Value::Boolean(true)
    );
}

/// A proxy inserted by an earlier reviver sees real define and delete
/// traps. A false result does not throw, and a new path has no source.
#[test]
fn proxy_reviver_effects() {
    assert_eq!(
        evaluate(
            r#"
            let trace = "";
            const proxy = new Proxy({d:1, w:2}, {
                deleteProperty(t,k) { trace += "D" + k; return false; },
                defineProperty(t,k,p) {
                    if (!p.configurable || !p.writable || !p.enumerable) throw 1;
                    trace += "W" + k + p.value;
                    return false;
                }
            });
            Reflect.deleteProperty = Reflect.defineProperty = function() { throw 2; };
            const result = JSON.parse('{"a":0,"b":{"d":1,"w":2}}',
                function(k,v,c) {
                    if (k === "a") this.b = proxy;
                    if (this === proxy) {
                        if (c.source !== undefined) throw 3;
                        if (k === "d") return undefined;
                        return 7;
                    }
                    return v;
                });
            trace === "DdWw7" && result.b === proxy && result.b.d === 1 && result.b.w === 2;
        "#
        ),
        Value::Boolean(true)
    );
}

/// Array proxies coerce length once. Revoking the list during spacing
/// leaves the already collected names in force.
#[test]
fn proxy_array_length_and_spacing() {
    assert_eq!(
        evaluate(
            r#"
            let order = "";
            const list = Proxy.revocable([], {
                get(t,k) {
                    order += k;
                    if (k === "length") return {valueOf() { order += "V"; return 2.9; }};
                    return k === "0" ? "y" : "x";
                }
            });
            const space = new Number(0);
            space.valueOf = function() { order += "S"; list.revoke(); return 0; };
            const data = new Proxy([], {
                get(t,k) {
                    order += k;
                    if (k === "length") return 2;
                    if (k === "1") return {x: 1, z: 3, y: 2};
                }
            });
            JSON.stringify(data, list.proxy, space) === '[null,{"y":2,"x":1}]' &&
                order === "lengthV01StoJSONlength01";
        "#
        ),
        Value::Boolean(true)
    );
}

/// Integer-indexed and named keys are captured together. After a
/// resize the replacer still sees each key but reads the new bounds.
#[test]
fn typed_array_key_order_and_resize() {
    assert_eq!(
        evaluate(
            r#"
            const buffer = new ArrayBuffer(3, {maxByteLength: 4});
            const a = new Uint8Array(buffer);
            a[0] = 1; a[1] = 2; a[2] = 3;
            a["01"] = 4;
            a[Symbol()] = 5;
            let order = "";
            const text = JSON.stringify(a, function(k,v) {
                if (k === "") return v;
                if (this !== a) throw 1;
                order += k + "/";
                if (k === "0") buffer.resize(1);
                if (k === "1" || k === "2") {
                    if (v !== undefined) throw 2;
                    return null;
                }
                return v;
            });
            text === '{"0":1,"1":null,"2":null,"01":4}' && order === '0/1/2/01/' &&
                JSON.stringify(a, ['01', 0, 'length']) === '{"01":4,"0":1,"length":1}';
        "#
        ),
        Value::Boolean(true)
    );
}

/// Deleting an injected typed element fails silently. Defining the
/// next one coerces its value and updates aliases of the same buffer.
#[test]
fn revive_typed_elements() {
    assert_eq!(
        evaluate(
            r#"
            const a = new Uint8Array(2);
            const alias = new Uint8Array(a.buffer);
            a[0] = 10; a[1] = 11;
            let count = 0;
            const obj = JSON.parse('{"a":0,"b":[10,11]}', function(k,v,c) {
                if (k === "a") this.b = a;
                if (this === a) {
                    if (c.source !== undefined) throw 1;
                    if (k === "0") return undefined;
                    return {valueOf() { count++; return 259; }};
                }
                return v;
            });
            obj.b === a && alias[0] === 10 && alias[1] === 3 && count === 1;
        "#
        ),
        Value::Boolean(true)
    );
}

/// Catching a nested serializer's throw preserves the outer reviver's records.
/// Duplicates keep the last spelling. A new ancestor or zero sign drops the source.
#[test]
fn reviver_source_after_inner_throw() {
    assert_eq!(
        evaluate(
            r#"
            const sentinel = {};
            let seen = '';
            JSON.parse('{"a":5,"\\u0062":1e0,"b":1.00,"c":{"v":1},"z":-0}',
                function(k,v,ctx) {
                    if (k === 'a') {
                        try {
                            JSON.stringify([{toJSON() { throw sentinel; }}]);
                            throw 1;
                        } catch (e) {
                            if (e !== sentinel) throw e;
                        }
                        this.c = {v:1};
                        this.z = 0;
                    }
                    seen += k + '=' + (Object.hasOwn(ctx,'source') ? ctx.source : '?') + ',';
                    return v;
                });
            seen === 'a=5,b=1.00,v=?,c=?,z=?,=?,';
        "#
        ),
        Value::Boolean(true)
    );
}

/// Equal duplicate values retain the last source token. A reviver writing
/// through a proxy propagates a typed element's conversion error.
#[test]
fn reviver_typed_proxy() {
    assert_eq!(
        evaluate(
            r#"
            const bytes = new Uint8Array([5]);
            let trace = "";
            const proxy = new Proxy(bytes, {defineProperty(t,k,d) {
                trace += k;
                return Reflect.defineProperty(t,k,d);
            }});
            function replace(value) {
                return JSON.parse('{"a":1,"b":0,"a":1e0}', function(k,v,c) {
                    if (k === "a") {
                        if (c.source !== "1e0") throw 1;
                        this.b = proxy;
                    }
                    return this === proxy ? value : v;
                });
            }
            try { replace(Symbol()); throw 2; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
            bytes[0] === 5 && replace(257).b === proxy && bytes[0] === 1 && trace === "00";
        "#
        ),
        Value::Boolean(true)
    );
}

/// The last spelling of a duplicate survives even when both decimals round
/// to the same Number. The reviver can recover its exact integer from source.
#[test]
fn duplicate_after_rounding() {
    assert_eq!(
        evaluate(
            r#"
            const obj = JSON.parse('{"n":9007199254740992,"\\u006e":9007199254740993}',
                (k, v, c) => k === 'n' ? BigInt(c.source) : v);
            obj.n === 9007199254740993n;
            "#
        ),
        Value::Boolean(true)
    );
}
