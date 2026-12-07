//! Observable interception during regular expression construction and use.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(script: &str) {
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// The plain call can return the argument unchanged. Construction reads
/// source and flags before prototype lookup and both string conversions.
#[test]
fn construction() {
    check(
        r#"
        let trace = "";
        const ctor = RegExp;
        const proto = Object.create(ctor.prototype);
        const derived = new Proxy(Object.bind(null), {
            get(t, k, receiver) {
                if (k !== "prototype" || receiver !== derived) throw 1;
                trace += "P";
                return proto;
            }
        });
        const pattern = new Proxy({}, {
            get(t, k, receiver) {
                if (receiver !== pattern) throw 2;
                if (k === Symbol.match) { trace += "M"; return true; }
                if (k === "constructor") { trace += "C"; return ctor; }
                if (k === "source") {
                    trace += "S";
                    return { toString() { trace += "s"; return "^abc$"; } };
                }
                if (k === "flags") {
                    trace += "F";
                    return { toString() { trace += "f"; return "ig"; } };
                }
                throw 3;
            }
        });
        Reflect.get = function () { throw 4; };
        RegExp = null;
        const identity = ctor(pattern);
        const r = Reflect.construct(ctor, [pattern], derived);
        trace === "MCMSFPsf" && identity === pattern &&
            Object.getPrototypeOf(r) === proto && r.flags === "gi" && r.test("ABC")
    "#,
    );
}

/// A primitive prototype triggers `GetFunctionRealm`, which observes a
/// revocation. A valid returned prototype bypasses that fallback.
#[test]
fn revoke_during_prototype_lookup() {
    check(
        r#"
        let trace = "";
        const pattern = { toString() { trace += "s"; return "a"; } };
        function make(proto) {
            const rev = Proxy.revocable(Object.bind(null), {
                get(t, k) {
                    if (k !== "prototype") throw 1;
                    trace += "P";
                    rev.revoke();
                    return proto;
                }
            });
            return Reflect.construct(RegExp, [pattern], rev.proxy);
        }
        let rejected = false;
        try { make(null); } catch (e) { rejected = e instanceof TypeError; }
        const r = make(RegExp.prototype);
        trace === "PPs" && rejected && r.test("a")
    "#,
    );
}

/// Each boolean lookup keeps its initial receiver, checks the live
/// prototype and observes only properties reached before a guest throw.
#[test]
fn flags_order() {
    check(
        r#"
        const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
        let trace = "";
        const marker = {};
        let stop = false;
        const proxy = new Proxy({}, {
            get(t, k, receiver) {
                if (receiver !== object) throw 1;
                trace += k + " ";
                if (stop && k === "ignoreCase") throw marker;
                return true;
            }
        });
        const object = { get hasIndices() {
            trace += "d ";
            Object.setPrototypeOf(object, proxy);
            return true;
        }};
        const first = flags.call(object);
        stop = true;
        let thrown;
        try { flags.call(object); } catch (e) { thrown = e; }
        first === "dgimsuvy" && thrown === marker &&
            trace === "d global ignoreCase multiline dotAll unicode unicodeSets sticky d global ignoreCase "
    "#,
    );
}

/// Conversion of source precedes reading flags, including on proxies.
#[test]
fn display_order() {
    check(
        r#"
        let trace = "";
        const p = new Proxy({}, {
            get(t,k,r) {
                if (r !== p) throw 1;
                if (k === "source") {
                    trace += "S";
                    return { toString() { trace += "s"; return "a/b"; } };
                }
                if (k === "flags") {
                    trace += "F";
                    return { toString() { trace += "f"; return "gi"; } };
                }
                throw 2;
            }
        });
        RegExp.prototype.toString.call(p) === "/a/b/gi" && trace === "SsFf"
    "#,
    );
}

/// Intrinsic exec rejects an unbranded proxy before input conversion.
/// Test coerces first, reads the override and preserves its receiver.
#[test]
fn executable_hook() {
    check(
        r#"
        let trace = "";
        const input = new Proxy({}, {
            get(t,k,r) {
                if (k !== Symbol.toPrimitive || r !== input) throw 1;
                return function(hint) { trace += hint; return 57; };
            }
        });
        const p = new Proxy(/x/, {
            get(t,k,r) {
                if (k !== "exec" || r !== p) throw 2;
                trace += "E";
                return function(s) {
                    if (s !== "57" || this !== p) throw 3;
                    trace += "e";
                    return {};
                };
            }
        });
        const exec = RegExp.prototype.exec;
        const control = exec.call(/x/, "yx");
        let threw = false;
        try { exec.call(p,input); }
        catch (e) { threw = e instanceof TypeError; }
        control.index === 1 && control[0] === "x" && threw &&
            RegExp.prototype.test.call(p,input) && trace === "stringEe"
    "#,
    );
}

/// Test stringifies primitive input before getting a custom exec. A
/// symbol must throw without reading the property or invoking its hook.
#[test]
fn primitive_input_precedes_exec_lookup() {
    check(
        r#"
        const test = RegExp.prototype.test;
        const symbol = Symbol();
        let reads = 0;
        const rx = { get exec() {
            ++reads;
            return function(s) { return this === rx && s === "1" ? {} : null; };
        }};
        const hit = test.call(rx, 1);
        let threw = false;
        try { test.call(rx, symbol); } catch (e) { threw = e instanceof TypeError; }
        hit && threw && reads === 1
    "#,
    );
}

/// A nested trap can invoke the same test again. Every call uses a guest
/// frame and respects the frame quota even on a small native stack.
#[test]
fn nested_test() {
    let source = r#"
        const test = RegExp.prototype.test;
        let depth = 0;
        const p = new Proxy({}, {
            get(t,k,r) {
                if (r !== p || k !== "exec") throw 1;
                if (++depth < 32 && !test.call(p, 1)) throw 2;
                return function(s) { return this === p && s === "1" ? {} : null; };
            }
        });
        let ok = false;
        try { ok = test.call(p,1); } catch (e) {}
        ok && depth === 32
    "#;
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(32));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trap-free forwarding preserves the receiver. Revocation stops a flags
/// read even after an earlier getter returned successfully.
#[test]
fn flags_forwarding_and_revocation() {
    check(
        r#"
        const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
        const p = new Proxy({hasIndices: true, global: true, unicodeSets: 1, sticky: true}, {});
        let events = "";
        const rev = Proxy.revocable({
            get hasIndices() {
                if (this !== rev.proxy) throw 1;
                events += "d";
                rev.revoke();
                return true;
            },
            get global() { events += "g"; return true; }
        }, {});
        let failed = false;
        try { flags.call(rev.proxy); } catch (e) { failed = e instanceof TypeError; }
        flags.call(p) === "dgvy" && failed && events === "d"
    "#,
    );
}

/// Borrowed accessors keep their brand check under different property names.
/// An incompatible source aborts before reading flags.
#[test]
fn aliased_getter_observes_the_original_receiver() {
    check(
        r#"
        const p = RegExp.prototype;
        const global = Object.getOwnPropertyDescriptor(p, "global").get;
        const r = /a/g;
        Object.defineProperty(r, "source", {get: global});
        let reads = 0;
        const holder = { get flags() { reads++; return "i"; } };
        Object.defineProperty(holder, "source", {get: global});
        let errors = 0;
        for (const receiver of [holder, Object.create(p)]) {
            try { p.toString.call(receiver); }
            catch (e) { if (e instanceof TypeError) errors++; }
        }
        const numbers = { source: -18446744073709551617n, flags: 12n };
        p.toString.call(r) === "/true/g" && reads === 0 && errors === 2 &&
            p.toString.call(numbers) === "/-18446744073709551617/12"
    "#,
    );
}

/// A non-callable exec override falls back without reading its properties.
/// Even a non-global matcher converts `lastIndex` and propagates type errors.
#[test]
fn fallback_still_converts_the_index() {
    check(
        r#"
        const r = /a/;
        let traps = 0;
        r.exec = new Proxy({}, { get() { traps++; throw 1; } });
        const boxed = Object(19);
        r.lastIndex = boxed;
        const hit = r.test("a") && r.lastIndex === boxed;
        let errors = 0;
        for (const index of [Symbol(), 1n]) {
            r.lastIndex = index;
            try { r.test("a"); }
            catch (e) { if (e instanceof TypeError && r.lastIndex === index) errors++; }
        }
        hit && errors === 2 && traps === 0
    "#,
    );
}
