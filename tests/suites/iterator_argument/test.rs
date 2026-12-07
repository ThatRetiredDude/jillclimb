//! Iterator callback validation and abrupt completion through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Every callback role rejects non-callables before reading next. A throwing
/// return accessor cannot replace the fresh intrinsic error or see the argument.
#[test]
fn rejected_callbacks() {
    check(
        r"
        const Original = TypeError;
        TypeError = function () { throw 42; };
        let reads = 0, closes = 0, previous;
        const input = new Proxy({}, { get() { ++reads; throw 1; } });
        const receiver = {
            get next() { ++reads; throw 2; },
            get return() { ++closes; throw 3; }
        };
        const roles = {
            every: 'predicate', some: 'predicate', filter: 'predicate', find: 'predicate',
            map: 'mapper', flatMap: 'mapper', forEach: 'procedure', reduce: 'reducer'
        };
        Object.defineProperty(Original.prototype, 'message', { set() { ++reads; } });
        let count = 0;
        for (const name of Object.keys(roles)) {
            for (const bad of [input, undefined, Symbol()]) {
                try {
                    Iterator.prototype[name].call(receiver, bad);
                } catch (error) {
                    if (Object.getPrototypeOf(error) !== Original.prototype || error === previous)
                        throw 4;
                    const d = Object.getOwnPropertyDescriptor(error, 'message');
                    if (d.enumerable || !d.writable || !d.configurable ||
                        d.value !== roles[name] + ' is not a function')
                        throw 5;
                    previous = error;
                    ++count;
                }
            }
        }
        reads === 0 && closes === 24 && count === 24
    ",
    );
}

/// A revoked callable Proxy is still callable. Empty sources never invoke
/// it, and helpers must defer invoking it until they actually consume a value.
#[test]
fn revoked_callable() {
    check(
        r"
        const pair = Proxy.revocable(() => 1, {});
        pair.revoke();
        const empty = [].values().every(pair.proxy);
        let started = false, closed = 0;
        function* source() {
            try { started = true; yield 1; } finally { ++closed; }
        }
        const helper = source().map(pair.proxy);
        const lazy = !started && closed === 0;
        let threw = false;
        try { helper.next(); } catch (error) { threw = error instanceof TypeError; }
        empty && lazy && started && closed === 1 && threw
    ",
    );
}

/// Nested guest close callbacks cannot consume proportional native stack or
/// displace the earlier abrupt completion with a deeper rejection.
#[test]
fn nested_closes() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                r"
            let depth = 0;
            const source = {
                return() {
                    if (++depth < 128) Iterator.prototype.map.call(this, null);
                    throw 1;
                }
            };
            let primary = false;
            try { Iterator.prototype.find.call(source, false); }
            catch (error) { primary = error.message === 'predicate is not a function'; }
            primary && depth === 128
        ",
            )
        })
        .unwrap()
        .join()
        .unwrap();
}
