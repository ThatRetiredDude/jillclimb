//! Proxy call and construct tests through the public compiler and runtime.
#![cfg(test)]
#![forbid(unsafe_code)]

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
