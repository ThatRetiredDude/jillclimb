//! Proxy call and construct tests through the public compiler and runtime.
#![cfg(test)]
#![forbid(unsafe_code)]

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
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|error| panic!("cannot execute {source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// An apply trap receives the handler as this, the argument receiver as
/// supplied, and a fresh array with own elements despite inherited setters.
#[test]
fn apply() {
    check(
        r#"
        let previous;
        function target(a, b) { "use strict"; return this + a + b; }
        const handler = {
            apply(f, receiver, args) {
                if (this !== handler || f !== target || receiver !== 2) throw 1;
                if (previous === args || !Array.isArray(args) || args.length !== 2) throw 2;
                previous = args;
                return Reflect.apply(f, receiver, args);
            }
        };
        const p = new Proxy(target, handler);
        const args = { length: 2, 0: 3, 1: 4 };
        Reflect.defineProperty(Array.prototype, "0", {set(x) { throw 3; }});
        Reflect.apply(p, 2, args) === 9 && Reflect.apply(p, 2, args) === 9;
    "#,
    );
}

/// An inherited getter can revoke the current call while returning a
/// usable trap. The next invocation must fail without consulting it again.
#[test]
fn revoke_during_lookup() {
    check(
        r#"
        let reads = 0;
        function target() { throw 1; }
        const handler = {};
        const pair = Proxy.revocable(target, handler);
        Reflect.setPrototypeOf(handler, {
            get apply() {
                if (this !== handler) throw 2;
                reads++;
                pair.revoke();
                return function(f, receiver, args) {
                    return this === handler && f === target && receiver === pair && args[0] === 7;
                };
            }
        });
        if (!pair.proxy(7)) throw 3;
        if (pair.revoke() !== undefined || typeof pair.proxy !== "function") throw 4;
        try { pair.proxy(); throw 5; } catch (e) { if (!(e instanceof TypeError)) throw 6; }
        reads === 1 && Function.prototype.toString.call(pair.proxy).includes("[native code]");
    "#,
    );
}

/// Construction receives the actual new target and requires an object
/// result. An absent trap passes the alternate target on to the constructor.
#[test]
fn construct() {
    check(
        r#"
        function C(a, b) { this.nt = new.target; this.n = a + b; }
        function D() {}
        const handler = {
            construct(f, args, nt) {
                if (this !== handler || f !== C || !Array.isArray(args)) throw 1;
                if (nt === p) return args;
                if (nt === D) return Reflect.construct(f, args, nt);
                return 7;
            }
        };
        const p = new Proxy(C, handler);
        if ((new p(1, 2))[1] !== 2) throw 2;
        const instance = Reflect.construct(p, [2, 3], D);
        if (instance.nt !== D || instance.n !== 5) throw 3;
        try { Reflect.construct(p, [], C); throw 4; }
        catch (e) { if (!(e instanceof TypeError)) throw 5; }
        handler.construct = null;
        const forwarded = Reflect.construct(p, [4, 5], D);
        forwarded.nt === D && forwarded.n === 9 && Reflect.getPrototypeOf(forwarded) === D.prototype;
    "#,
    );
}

/// Callability and constructability come from the target. Invalid
/// targets fail before accessing the argument list or a trap getter.
#[test]
fn eligibility() {
    check(
        r#"
        let read = false;
        const handler = {
            get apply() { read = true; },
            get construct() { read = true; }
        };
        const args = {get length() { read = true; return 0; }};
        function fails(f) {
            try { f(); } catch (e) { return e instanceof TypeError; }
            return false;
        }
        const plain = new Proxy({}, handler);
        const arrow = new Proxy(() => 1, handler);
        if (!fails(() => Proxy({}, handler)) || !fails(() => new Proxy(1, handler))) throw 1;
        if (!fails(() => Proxy.revocable({}, null))) throw 2;
        if (!fails(() => Reflect.apply(plain, null, args))) throw 3;
        if (!fails(() => Reflect.construct(arrow, args))) throw 4;
        if (!fails(() => Reflect.construct(Object, args, arrow))) throw 5;
        if (!fails(() => plain())) throw 6;
        if (!fails(() => new plain())) throw 7;
        if (!fails(() => Reflect.apply({}, null, args))) throw 8;
        !read && typeof plain === "object" && typeof arrow === "function";
    "#,
    );
}

/// Guest exceptions from lookup and invocation retain their identity.
/// A non-callable trap is a catchable `TypeError`. A null trap forwards.
#[test]
fn completion() {
    check(
        r#"
        const marker = {};
        function target(x) { "use strict"; return this === undefined && x === marker; }
        const handler = {
            get apply() { throw marker; },
            construct() { throw marker; }
        };
        const p = new Proxy(target, handler);
        try { p(); throw 1; } catch (e) { if (e !== marker) throw 2; }
        try { new p(); throw 3; } catch (e) { if (e !== marker) throw 4; }
        Reflect.defineProperty(handler, "apply", {value: 42});
        try { p(); throw 5; } catch (e) { if (!(e instanceof TypeError)) throw 6; }
        Reflect.defineProperty(handler, "apply", {value: null});
        p(marker);
    "#,
    );
}

/// Every proxy uses a guest frame. The exact frame boundary succeeds
/// on a 128 KiB native stack and exhaustion bypasses guest catch.
#[test]
fn metered_frames() {
    let source = r#"
        function target(n) { return n; }
        let p = target;
        const handler = {};
        for (let i = 0; i < 256; i++) p = new Proxy(p, handler);
        let result;
        try { result = p(7); } catch (e) { result = 8; }
        result;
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
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(258));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
            policy.set(Resource::Frames, Limit::Finite(257));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Binding snapshots the prototype first. The own length descriptor only
/// controls whether to Get length. Public Reflect replacements cannot interfere.
#[test]
fn bind_metadata_order() {
    check(
        r#"
        const parent = {};
        const receiver = {};
        const getParent = Reflect.getPrototypeOf;
        Reflect.get = Reflect.getPrototypeOf = Reflect.getOwnPropertyDescriptor = () => { throw 1; };
        let trace = "", present = true;
        function f(x) { return this === receiver && x === 23; }
        const p = new Proxy(f, {
            getPrototypeOf(t) { if (t !== f) throw 2; trace += "P"; return parent; },
            getOwnPropertyDescriptor(t, k) {
                if (t !== f || k !== "length") throw 3;
                trace += "H";
                if (present) return { value: 99, configurable: true };
            },
            get(t, k, r) {
                if (t !== f || r !== p) throw 4;
                if (k === "length") { trace += "L"; return 5.9; }
                if (k === "name") { trace += "N"; return "trap"; }
                throw 5;
            }
        });
        const bind = Function.prototype.bind;
        const first = bind.call(p, receiver, 23);
        if (getParent(first) !== parent || first.length !== 4 || first.name !== "bound trap") throw 6;
        present = false;
        const second = bind.call(p, receiver, 23);
        getParent(second) === parent && second.length === 0 && first() && second() && trace === "PHLNPHN";
    "#,
    );
}

/// The instance operator reads the method before the prototype and
/// observes each live parent trap, including a transient self reference.
#[test]
fn instance_trap_order() {
    check(
        r#"
        const marker = {};
        const has = Symbol.hasInstance;
        const ordinary = Function.prototype[has];
        let trace = "", first = true;
        const ctor = new Proxy(function() {}, {
            get(t, k, r) {
                if (r !== ctor) throw 1;
                if (k === has) { trace += "H"; return ordinary; }
                if (k === "prototype") { trace += "P"; return marker; }
                throw 2;
            }
        });
        const value = new Proxy({}, {
            getPrototypeOf() {
                trace += "V";
                if (first) { first = false; return value; }
                return marker;
            }
        });
        const custom = new Proxy({}, {
            get(t, k, r) {
                if (k !== has || r !== custom) throw 3;
                return function(x) { return this === custom && x === 17; };
            }
        });
        Reflect.getPrototypeOf = Reflect.get = () => { throw 4; };
        !(3 instanceof ctor) && value instanceof ctor && 17 instanceof custom && trace === "HHPVV";
    "#,
    );
}

/// Forwarding retains new.target. Only a primitive prototype result
/// needs realm lookup, which observes revocation inside the get trap.
#[test]
fn constructor_realm_after_revocation() {
    check(
        r#"
        let entered = 0, reads = 0;
        function C() { entered++; this.target = new.target; }
        const p = new Proxy(C, {});
        Reflect.get = () => { throw 1; };
        const instance = new p();
        if (instance.target !== p || Object.getPrototypeOf(instance) !== C.prototype) throw 2;
        function alternate(result) {
            const pair = Proxy.revocable(C, {
                get(t, k, r) {
                    if (k !== "prototype" || r !== pair.proxy) throw 3;
                    reads++;
                    pair.revoke();
                    return result;
                }
            });
            return pair.proxy;
        }
        const marker = {};
        const other = alternate(marker);
        const provided = Reflect.construct(C, [], other);
        if (provided.target !== other || Object.getPrototypeOf(provided) !== marker) throw 4;
        try { Reflect.construct(C, [], alternate(null)); throw 5; }
        catch (e) { if (!(e instanceof TypeError)) throw 6; }
        const pair = Proxy.revocable(C, {});
        const bound = Function.prototype.bind.call(pair.proxy);
        Object.defineProperty(bound, "prototype", { get() { pair.revoke(); return 0; } });
        try { Reflect.construct(C, [], bound); throw 7; }
        catch (e) { if (!(e instanceof TypeError)) throw 8; }
        entered === 2 && reads === 2;
    "#,
    );
}

/// Repeated proxy parent queries resume in the same frame. A dynamic
/// chain can revisit a proxy many times on a small native stack.
#[test]
fn repeated_parent_queries() {
    let program = run(compile(
        &Local,
        r#"
        function C() {}
        let visits = 0;
        const node = new Proxy({}, {
            getPrototypeOf() { return ++visits < 512 ? node : C.prototype; }
        });
        node instanceof C && visits === 512;
        "#,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut policy = Policy::default();
            policy.set(Resource::Frames, Limit::Finite(8));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A nested ownKeys trap converts its length before reading elements. An
/// abrupt conversion skips target validation and both lists can be collected again.
#[test]
fn nested_key_list_conversion() {
    check(
        r#"
        const marker = {}, key = Symbol();
        let fail = true, trace = "";
        const inner = new Proxy({}, {
            ownKeys() {
                return {
                    length: {
                        [Symbol.toPrimitive](hint) {
                            if (hint !== "number") throw 1;
                            trace += "L";
                            if (fail) throw marker;
                            return 1.9;
                        }
                    },
                    get 0() { trace += "I"; return key; },
                    get 1() { throw 2; }
                };
            }
        });
        const target = new Proxy({}, {
            isExtensible() { trace += "E"; return true; }
        });
        const outer = new Proxy(target, {
            ownKeys() {
                return {
                    length: 2,
                    0: "x",
                    get 1() { trace += "O"; return Reflect.ownKeys(inner)[0]; }
                };
            }
        });
        try { Reflect.ownKeys(outer); throw 3; }
        catch (e) { if (e !== marker || trace !== "OL") throw 4; }
        fail = false;
        const keys = Reflect.ownKeys(outer);
        trace === "OLOLIE" && keys.length === 2 && keys[0] === "x" && keys[1] === key;
    "#,
    );
}

/// Each lookup observes the current trap. A getter can revoke its proxy
/// and return null to forward this call, but the next call must fail.
#[test]
fn key_trap_lookup_and_revocation() {
    check(
        r#"
        let calls = 0;
        const p = Proxy.revocable({ x: 1 }, {
            get ownKeys() {
                if (++calls === 1) return 42;
                if (calls === 2) return () => null;
                p.revoke();
                return null;
            }
        });
        function rejected() {
            try { Reflect.ownKeys(p.proxy); return false; }
            catch (e) { return e instanceof TypeError; }
        }
        if (!rejected() || !rejected()) throw 1;
        const keys = Reflect.ownKeys(p.proxy);
        rejected() && calls === 3 && keys.length === 1 && keys[0] === "x";
    "#,
    );
}

/// A proxy list intercepts length conversion and each following Get.
/// Invalid constructors fail before any of those effects.
#[test]
fn argument_trap_order() {
    check(
        r#"
        let trace = "";
        const target = [3, 4];
        const args = new Proxy(target, {
            get(t, k, r) {
                if (t !== target || r !== args) throw 1;
                if (k === "length") {
                    trace += "L";
                    return { valueOf() { trace += "V"; return 2; } };
                }
                if (k === "0") { trace += "A"; t[1] = 5; return 6; }
                if (k === "1") { trace += "B"; return t[1]; }
                throw 2;
            }
        });
        function C(a, b) { this.sum = a + b; trace += "C"; }
        const invalid = new Proxy(() => 0, {});
        Reflect.get = () => { throw 3; };
        try { Reflect.construct(C, args, invalid); throw 4; }
        catch (e) { if (!(e instanceof TypeError)) throw 5; }
        const obj = Reflect.construct(C, args);
        C.apply(obj, args);
        trace === "LVABCLVABC" && obj.sum === 11;
    "#,
    );
}
