//! Observable Proxy descriptor checks through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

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

/// Descriptor side effects precede missing-key errors. Diagnose fixed
/// keys before configurable keys, preserving UTF-16 and hiding symbols.
#[test]
fn own_key_diagnostics() {
    check(
        r#"
        const key = '\ud888', marker = {}, hidden = Symbol('private-key');
        let target = {first: 1};
        Object.defineProperty(target, key, {value: 2});
        Object.preventExtensions(target);
        let log = "", shouldThrow = true;
        const inner = new Proxy(target, { getOwnPropertyDescriptor(t, k) {
            log += k;
            if (k === key && shouldThrow) throw marker;
            return Reflect.getOwnPropertyDescriptor(t, k);
        }});
        const outer = new Proxy(inner, {ownKeys() {return []}});
        try {Reflect.ownKeys(outer); throw 1} catch (e) {
            if (e !== marker || log !== "first" + key) throw 2;
        }
        shouldThrow = false;
        try {Reflect.ownKeys(outer); throw 3} catch (e) {
            if (!(e instanceof TypeError) || !e.message.includes(key) ||
                !e.message.includes("non-configurable")) throw 4;
        }
        const secret = Object.freeze({[hidden]: 0});
        try {Reflect.ownKeys(new Proxy(secret, {ownKeys(){return []}})); throw 5}
        catch (e) {
            if (!(e instanceof TypeError) || e.message.includes('private-key')) throw 6;
        }
        const extra = new Proxy(target, {ownKeys() {return [key, "first", "x", "y"]}});
        try {Reflect.ownKeys(extra); throw 7}
        catch (e) { if (!(e instanceof TypeError) || !e.message.includes("'x'")) throw 8; }
        const replaced = new Proxy(target, {ownKeys() {return [key, "x"]}});
        try {Reflect.ownKeys(replaced); throw 9}
        catch (e) {
            if (!(e instanceof TypeError) || !e.message.includes("missing key 'first'"))
                throw 10;
        }
        true
    "#,
    );
}

/// Reject a primitive target or handler without running guest conversion
/// hooks. `Proxy.revocable` checks the target before the handler too.
#[test]
fn invalid_proxy_arguments() {
    check(
        r#"
        function poison() { throw 1 }
        Symbol.prototype.toString = BigInt.prototype.toString = poison;
        const target = new Proxy({}, {get: poison});
        for (const create of [(t, h) => new Proxy(t, h), Proxy.revocable]) {
            try { create(Symbol(), 0n); throw 2 }
            catch (e) {
                if (!(e instanceof TypeError) || !e.message.includes('target') ||
                    !e.message.endsWith('Symbol()')) throw e;
            }
            try { create(target, 1n); throw 3 }
            catch (e) {
                if (!(e instanceof TypeError) || !e.message.includes('handler') ||
                    !e.message.endsWith('BigInt')) throw e;
            }
        }
        true
    "#,
    );
}

/// Get and define distinguish five target conflicts. Each creates a
/// fresh intrinsic error without disclosing the key or coercing a value.
#[test]
fn descriptor_conflicts() {
    check(
        r"
        const Type = TypeError, key = Symbol('private-key');
        TypeError = null;
        const poison = new Proxy({}, {get() {throw 1;}});
        Object.defineProperty(Type.prototype, 'message', {get() {throw 2;}});
        let previous;
        function verify(target, update, get, define) {
            const proxy = new Proxy(target, {
                getOwnPropertyDescriptor() { return update; },
                defineProperty() { return true; }
            });
            for (const op of ['getOwnPropertyDescriptor', 'defineProperty']) {
                try {
                    Reflect[op](proxy, key, update);
                    return false;
                } catch (e) {
                    if (e === previous || Object.getPrototypeOf(e) !== Type.prototype)
                        return false;
                    previous = e;
                    const d = Object.getOwnPropertyDescriptor(e, 'message');
                    const reason = op === 'defineProperty' ? define : get;
                    if (d.enumerable || !d.writable || !d.configurable ||
                        !d.value.includes(op) || !d.value.includes(reason) ||
                        d.value.includes('private-key')) return false;
                }
            }
            return true;
        }
        const fixed = {value: poison, configurable: false};
        const open = Object.defineProperty({}, key, {configurable: true});
        const writable = Object.defineProperty({}, key, {writable: true});
        const locked = Object.defineProperty({}, key, {value: -0});
        verify(Object.preventExtensions({}), fixed, 'non-extensible', 'non-extensible') &&
            verify({}, fixed, 'missing', 'was not created') &&
            verify(open, fixed, 'configurable', 'still configurable') &&
            verify(writable, {writable: false}, 'still writable', 'still writable') &&
            verify(locked, {value: +0}, 'descriptor conflicts', 'descriptor conflicts')
        ",
    );
}

/// Invalid trap results skip target reads. A descriptor getter cannot
/// change the facts captured before conversion, even on a nested Proxy.
#[test]
fn descriptor_effects() {
    check(
        r"
        const key = 'x', raw = {}, marker = {};
        let log = '', result = 3;
        const target = new Proxy(raw, {
            getOwnPropertyDescriptor(t, k) { log += 'o'; return Reflect.getOwnPropertyDescriptor(t, k); },
            isExtensible(t) { log += 'e'; return Reflect.isExtensible(t); }
        });
        const proxy = new Proxy(target, {
            getOwnPropertyDescriptor() { log += 'g'; return result; },
            defineProperty() { log += 'd'; return false; }
        });
        function rejected(reason, trace) {
            log = '';
            try { Reflect.getOwnPropertyDescriptor(proxy, key); }
            catch (e) { return log === trace && e instanceof TypeError && e.message.includes(reason); }
            return false;
        }
        if (Reflect.defineProperty(proxy, key, {}) || log !== 'd' ||
            !rejected('object or undefined', 'g')) throw 1;
        result = { get configurable() {
            log += 'c';
            Object.defineProperty(raw, key, {value: 1});
            return false;
        }, value: 1 };
        if (!rejected('missing', 'goec')) throw 2;
        result = undefined;
        if (!rejected('non-configurable', 'go')) throw 3;
        result = {get enumerable() { log += 'a'; throw marker; }};
        log = '';
        let caught;
        try { Reflect.getOwnPropertyDescriptor(proxy, key); } catch (e) { caught = e; }
        caught === marker && log === 'goea'
        ",
    );
}

/// Apply real trap effects before checking target restrictions. A
/// successful freeze, matching NaNs and missing optional fields are legal.
#[test]
fn genuine_restrictions() {
    check(
        r"
        const key = 'x', raw = {x: 1};
        const proxy = new Proxy(raw, {
            defineProperty(t, k, d) {
                Reflect.defineProperty(t, k, d);
                return true;
            },
            getOwnPropertyDescriptor(t, k) {
                return Reflect.getOwnPropertyDescriptor(t, k);
            }
        });
        if (!Reflect.defineProperty(proxy, key, {configurable: false, value: NaN}) ||
            !Reflect.defineProperty(proxy, key, {writable: false}) ||
            !Reflect.defineProperty(proxy, key, {value: NaN}) ||
            !Reflect.defineProperty(proxy, key, {})) throw 1;
        const d = Reflect.getOwnPropertyDescriptor(proxy, key);
        const closed = Object.preventExtensions({x: 1});
        const hiding = new Proxy(closed, {getOwnPropertyDescriptor() {}});
        if (Reflect.getOwnPropertyDescriptor(hiding, 'missing') !== undefined) throw 2;
        let rejected = false;
        try { Reflect.getOwnPropertyDescriptor(hiding, key); }
        catch (e) { rejected = e instanceof TypeError && e.message.includes('non-extensible'); }
        rejected && Number.isNaN(d.value) && !d.configurable && !d.writable && d.enumerable
        ",
    );
}

/// Revocation during descriptor conversion must look the same whether
/// or not the numeric key's spelling is already stored in the heap.
#[test]
fn revoked_definition() {
    check(
        r"
        function probe(define, key) {
            const {proxy, revoke} = Proxy.revocable({}, {});
            let reads = 0;
            try {
                define(proxy, key, {get value() { ++reads; revoke(); }});
            } catch (e) {
                if (reads !== 1 || !(e instanceof TypeError)) throw e;
                return Object.getOwnPropertyDescriptor(e, 'message');
            }
            throw 1;
        }
        function consistent(define, key) {
            const before = probe(define, key);
            const after = probe(define, String(key));
            return before !== undefined && after !== undefined &&
                before.value === after.value;
        }
        const direct = consistent(Object.defineProperty, 8123796);
        const reflected = consistent(Reflect.defineProperty, 8123797);
        direct && reflected
        ",
    );
}
