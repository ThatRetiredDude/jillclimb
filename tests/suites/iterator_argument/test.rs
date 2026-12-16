//! Iterator argument validation and abrupt completion through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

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
                        d.value !== roles[name] + ' must be a function')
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
            catch (error) { primary = error.message === 'predicate must be a function'; }
            primary && depth === 128
        ",
            )
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Take and drop coerce once and preserve an initiating guest throw.
/// A different failure in the return getter cannot replace the first one.
#[test]
fn limits() {
    check(
        r"
        let log = '', count = 0;
        const token = {};
        const source = {
            get next() { log += 'n'; throw 1; },
            get return() { log += 'r'; throw 2; }
        };
        const cases = [
            [NaN, RangeError, 'limit must not be NaN'],
            [-Infinity, RangeError, 'limit must not be negative'],
            [2 ** 53, RangeError, 'finite limit must be less than 2^53'],
            [Symbol('private'), TypeError, 'iterator limit cannot be a symbol'],
            [1n, TypeError, 'iterator limit cannot be a BigInt']
        ];
        for (const key of ['take', 'drop']) {
            for (const [x, kind, message] of cases) {
                log = '';
                const arg = { [Symbol.toPrimitive](hint) { log += hint; return x; } };
                try { Iterator.prototype[key].call(source, arg); }
                catch (error) {
                    if (log !== 'numberr' || !(error instanceof kind) || error.message !== message)
                        throw 3;
                    ++count;
                }
            }
            log = '';
            try {
                Iterator.prototype[key].call(source, { valueOf() { log += 'v'; throw token; } });
            } catch (error) {
                if (error !== token || log !== 'vr') throw 4;
                ++count;
            }
            log = '';
            try {
                Iterator.prototype[key].call(source, { [Symbol.toPrimitive]() { return {}; } });
            } catch (error) {
                if (!(error instanceof TypeError) || log !== 'r') throw 5;
                ++count;
            }
        }
        count === 14 &&
            [1].values().take(-0.5).next().done && [1].values().drop(-0.5).next().value === 1 &&
            [1].values().take(Infinity).next().value === 1 && [1].values().drop(Infinity).next().done &&
            [1,2].values().drop('1.8').next().value === 2 &&
            [1].values().take(Number.MAX_SAFE_INTEGER).next().value === 1
        ",
    );
}

/// Widths and skipped counts reject objects without coercion. A bad width
/// takes precedence over a bad undersized policy and every rejection closes.
#[test]
fn noncoercing_counts() {
    check(
        r"
        let next = 0, closes = 0, reads = 0, checked = 0;
        const source = {
            get next() { ++next; },
            return() { ++closes; return false; }
        };
        const bad = new Proxy({}, { get() { ++reads; throw 1; } });
        function rejects(method, first, second, kind, name) {
            try { Iterator.prototype[method].call(source, first, second); }
            catch (error) {
                if (!(error instanceof kind) || !error.message.startsWith(name)) throw 2;
                ++checked;
            }
        }
        for (const key of ['chunks', 'windows']) {
            const name = key === 'chunks' ? 'chunkSize' : 'windowSize';
            for (const width of [bad, 1.25, NaN, Infinity])
                rejects(key, width, bad, TypeError, name);
            for (const width of [-0, -1, 2 ** 32])
                rejects(key, width, bad, RangeError, name);
        }
        rejects('windows', 1, bad, TypeError, 'undersized');
        for (const skip of [bad, -0.25, NaN, '1'])
            rejects('includes', 1, skip, TypeError, 'skippedElements');
        for (const skip of [-1, -Infinity, 2 ** 53])
            rejects('includes', 1, skip, RangeError, 'skippedElements');
        next === 0 && reads === 0 && closes === 22 && checked === closes &&
            [NaN].values().includes(NaN) && [0].values().includes(-0, -0) &&
            ![1].values().includes(1, Infinity) && ![1].values().includes(1, Number.MAX_SAFE_INTEGER) &&
            [1].values().chunks(2 ** 32 - 1).next().value[0] === 1 &&
            [1].values().windows(2 ** 32 - 1, 'allow-partial').next().value[0] === 1
        ",
    );
}

/// Both directions of a strict length mismatch preserve the first error
/// through reverse closes, even when a return getter or method throws.
#[test]
fn unequal_inputs() {
    check(
        r#"
        const original = TypeError;
        TypeError = function () { throw 1; };
        function verify(keyed, first) {
            let trace = '', helper;
            function input(name) {
                return {
                    next() {
                        trace += name;
                        return {
                            done: name === (first ? 'a' : 'b'),
                            get value() { trace += 'v'; return undefined; }
                        };
                    },
                    get return() {
                        trace += 'r' + name;
                        if (name === 'c') {
                            try { helper.next(); }
                            catch (error) {
                                if (Object.getPrototypeOf(error) === original.prototype)
                                    trace += 'x';
                            }
                            throw 2;
                        }
                        return function () { trace += 't'; throw 3; };
                    }
                };
            }
            const a = input('a'), b = input('b'), c = input('c');
            const options = { mode: 'strict' };
            helper = keyed ? Iterator.zipKeyed({ a, b, c }, options) : Iterator.zip([a, b, c], options);
            try { helper.next(); }
            catch (error) {
                const d = Object.getOwnPropertyDescriptor(error, 'message');
                return Object.getPrototypeOf(error) === original.prototype &&
                    !d.enumerable && d.configurable && d.writable &&
                    d.value === "strict zip: iterators have different lengths" &&
                    helper.next().done && helper.return().done &&
                    trace === (first ? 'abrcxrbt' : 'avbrcxrat');
            }
            return false;
        }
        verify(true, true) && verify(true, false) && verify(false, true) && verify(false, false)
        "#,
    );
}

/// Join closes before reading next for a rejected separator and after
/// stepping for a rejected element. Close never replaces a guest throw.
#[test]
fn join_conversion_errors() {
    check(
        r"
        const original = TypeError, marker = {}, key = Symbol('secret');
        TypeError = null;
        let trace, previous;
        function verify(value, log, message) {
            for (const element of [false, true]) {
                const source = {
                    get next() {
                        trace += 'n';
                        return function() {
                            if (trace !== 'n') return {done: true};
                            trace += 'v';
                            return {value};
                        };
                    },
                    get return() { trace += 'r'; throw null; }
                };
                trace = '';
                try {
                    Iterator.prototype.join.call(source, element ? undefined : value);
                    return false;
                } catch (e) {
                    if (trace !== (element ? 'nv' : '') + log + 'r') return false;
                    if (message === null) {
                        if (e !== marker) return false;
                    } else {
                        if (e === previous || Object.getPrototypeOf(e) !== original.prototype)
                            return false;
                        previous = e;
                        const d = Object.getOwnPropertyDescriptor(e, 'message');
                        if (d.value !== message || d.enumerable || !d.writable || !d.configurable)
                            return false;
                    }
                }
            }
            return true;
        }
        const symbol = 'iterator join: cannot convert a symbol to text';
        const invalid = 'iterator join: cannot convert an object to text';
        verify(key, '', symbol) &&
            verify({[Symbol.toPrimitive](hint) {trace += hint; return key;}}, 'string', symbol) &&
            verify({[Symbol.toPrimitive]() {return {};}}, '', invalid) &&
            verify({[Symbol.toPrimitive]: 3}, '', invalid) &&
            verify({get toString() {trace += '!'; throw marker;}}, '!', null)
        ",
    );
}

/// The active Iterator constructor is abstract even through a bound
/// call. A different newTarget supplies its prototype exactly once.
#[test]
fn abstract_constructor() {
    check(
        r#"
        const Original = Iterator, Bound = Original.bind(null), Type = TypeError;
        Iterator = TypeError = null;
        const called = "cannot call Iterator without 'new'";
        const direct = 'subclass Iterator instead of constructing it directly';
        const poison = new Proxy({}, {get() {throw 1;}});
        let count = 0, previous;
        for (const [f, message] of [
            [() => Original(poison), called], [() => Bound(poison), called],
            [() => new Original(poison), direct], [() => new Bound(poison), direct]
        ]) {
            try { f(); }
            catch (e) {
                if (Object.getPrototypeOf(e) === Type.prototype &&
                    e !== previous && e.message === message) ++count;
                previous = e;
            }
        }
        let reads = 0;
        const proto = Object.create(null);
        const Other = new Proxy(function(){}, {
            get(t,k) { if (k !== 'prototype') throw 2; ++reads; return proto; }
        });
        const derived = Reflect.construct(Original, [poison], Other);
        const fallback = Reflect.construct(Original, [], Bound);
        count === 4 && reads === 1 && Object.getPrototypeOf(derived) === proto &&
            Object.getPrototypeOf(fallback) === Original.prototype
        "#,
    );
}

/// A detached setter still protects the original home without inspecting
/// guest names. A child can shadow a throwing inherited property.
#[test]
fn detached_prototype_setters() {
    check(
        r"
        const original = TypeError, home = Iterator.prototype, marker = {};
        TypeError = function() { throw marker; };
        let previous, reads = 0;
        for (const key of ['constructor', Symbol.toStringTag]) {
            const set = Object.getOwnPropertyDescriptor(home, key).set;
            Object.defineProperty(home, key, {get() { ++reads; throw marker; }});
            for (const receiver of [undefined, null, true, 7, 1n, 'private-input',
                                    Symbol('private-input'), home]) {
                let rejected = false;
                try { set.call(receiver, marker); }
                catch (e) {
                    const name = key === 'constructor' ? '.constructor' : '[Symbol.toStringTag]';
                    const reason = receiver === home ? name :
                        receiver === undefined ? 'undefined' : receiver === null ? 'null' : 'object';
                    rejected = Object.getPrototypeOf(e) === original.prototype && e !== previous &&
                        e.message.includes(reason) && !e.message.includes('private-input');
                    previous = e;
                }
                if (!rejected) throw 1;
            }
            const child = Object.create(home);
            let trace = '';
            const proxy = new Proxy(child, {
                getOwnPropertyDescriptor(t,k) {
                    trace += 'o';
                    return Reflect.getOwnPropertyDescriptor(t,k);
                },
                defineProperty(t,k,d) { trace += 'd'; return Reflect.defineProperty(t,k,d); },
                set(t,k,v,r) { trace += 's'; throw marker; }
            });
            if (set.call(proxy, marker) !== undefined || trace !== 'od' || child[key] !== marker)
                throw 2;
            let thrown;
            try { set.call(proxy, 3); } catch (e) { thrown = e; }
            if (trace !== 'odos' || thrown !== marker || child[key] !== marker) throw 3;
        }
        const stack = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
        let valid = false;
        try { stack.set.call(Error.prototype, 'private-input'); }
        catch (e) {
            valid = e instanceof original && e.message.includes('Error.prototype') &&
                !e.message.includes('private-input') && stack.get.call(e) === '';
        }
        valid && reads === 0
        ",
    );
}
