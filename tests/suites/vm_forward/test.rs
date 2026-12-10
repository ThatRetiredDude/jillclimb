#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::Budget;
use jillclimb_programs::Programs;

/// Constructor checks follow private targets. Snapshot readers can cancel
/// every hop independently of evaluation fuel, including the final target.
#[test]
fn constructor_work() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let programs = Programs::<Local>::new();
    for (target, expected) in [
        (Intrinsic::Object, true),
        (Intrinsic::FunctionPrototype, false),
    ] {
        let mut id = heap.intrinsic(target).unwrap();
        run(heap.reserve(&Local, &mut budget, 2000, 0)).unwrap();
        for _ in 0..1000 {
            id = heap
                .create_bound_function(&Local, &mut budget, id, None, Value::Undefined, &[])
                .unwrap();
        }
        assert_eq!(
            jillclimb_constructors::is_constructor(&Local, &mut budget, &heap, &programs, id)
                .unwrap(),
            expected
        );
        let mut remaining = 1000_u32;
        let result = jillclimb_constructors::is_constructor_with(&heap, &programs, id, || {
            remaining = remaining.checked_sub(1).ok_or(Fault::Cancelled)?;
            Ok(())
        });
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(remaining, 0);
    }
}

fn check(source: &str, expected: Value) {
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
        assert!(expected.same_value(value), "{value:?}");
    }
}

/// A getter for length and its numeric coercion precede indexed getters.
/// Each subsequent lookup observes mutations made by earlier callbacks.
#[test]
fn getter_order() {
    check(
        r#"
        let trace = 0;
        const list = {
            get length() {
                trace = trace * 10 + 1;
                return { valueOf() { trace = trace * 10 + 2; return 3.8; } };
            },
            get 0() { trace = trace * 10 + 3; this[1] = 4; return 7; },
            1: 5
        };
        function f(a, b, c) {
            "use strict";
            if (this !== 19 || c !== undefined) throw 1;
            return trace * 100 + a * 10 + b;
        }
        f.apply(19, list);
        "#,
        Value::Number(12374.0),
    );
}

/// Chained calls can forward a staged register window and then drop its
/// leading argument. Empty lists retain the strict receiver.
#[test]
fn nested_call() {
    check(
        r#"
        function f(x) { "use strict"; return this + x; }
        Function.prototype.call.apply(f, [7, 5]);
        "#,
        Value::Number(12.0),
    );
    check(
        r#"function f() { "use strict"; return this; } f.apply(-0, null);"#,
        Value::Number(-0.0),
    );
}

/// An indexed throw stops collection before the next getter and the call.
/// Both that throw and a throw by the final callee retain their identity.
#[test]
fn abrupt_completion() {
    check(
        r#"
        const reason = {};
        let n = 0;
        function f() { n = n + 10; throw reason; }
        const list = {
            length: 2,
            get 0() { throw reason; },
            get 1() { n = 100; }
        };
        try { f.apply(null, list); } catch (e) { if (e === reason) n = n + 1; }
        try { f.apply(null, []); } catch (e) { if (e === reason) n = n + 1; }
        n;
        "#,
        Value::Number(12.0),
    );
}

/// A huge guest-supplied length exhausts fuel or memory before storage
/// is requested. Guest code cannot catch either terminal fault.
#[test]
fn hostile_length() {
    let program = run(compile(
        &Local,
        "try { Object.apply(null, { length: 1e16 }); } catch (e) { 7; }",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut trusted = Policy::permissive();
    trusted.set(Resource::MemoryBytes, Limit::Finite(16 * 1024 * 1024));
    for policy in [Policy::default(), trusted] {
        let realm = Realm::new(&Local, &policy);
        assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
    }
}

/// Guest recursion through apply uses metered guest frames even when the
/// host executes the program on a 128 KiB native stack.
#[test]
fn deep_apply() {
    let source =
        "function f(n) { if (n === 0) return 0; return 1 + f.apply(null, [n - 1]); } f(512);";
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
            policy.set(Resource::Frames, Limit::Finite(1538));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(512.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The innermost bound receiver wins. Every prefix precedes its caller's
/// arguments. Object identities and the original length and name survive.
#[test]
fn bound_call() {
    check(
        r#"
        const receiver = {};
        function f(a, b, c, d) {
            "use strict";
            if (this !== receiver || d !== receiver) throw 1;
            return a * 100 + b * 10 + c;
        }
        const g = f.bind(receiver, 1).bind({}, 2);
        if (g.length !== 2 || g.name !== "bound bound f" || g.prototype !== undefined) throw 2;
        g.call(7, 3, receiver);
        "#,
        Value::Number(123.0),
    );
}

/// Construction retargets new.target at every matching bound wrapper.
/// An explicit unrelated new.target and its prototype are retained.
#[test]
fn bound_construction() {
    check(
        r#"
        function C(a, b, c) { this.nt = new.target; this.x = a * 100 + b * 10 + c; }
        function D() {}
        const receiver = {};
        const inner = C.bind(receiver, 1);
        const outer = inner.bind(receiver, 2);
        const a = new outer(3);
        const b = Reflect.construct(outer, [3], inner);
        const c = Reflect.construct(outer, [3], D);
        if (a.nt !== C || b.nt !== C || c.nt !== D) throw 1;
        if (Reflect.getPrototypeOf(c) !== D.prototype || receiver.x !== undefined) throw 2;
        if (!outer[Symbol.hasInstance](a) || outer[Symbol.hasInstance](c)) throw 3;
        a.x + b.x + c.x;
        "#,
        Value::Number(369.0),
    );
}

/// Binding captures the prototype before the length and name getters.
/// A length getter can change the target without changing the new wrapper.
#[test]
fn bound_metadata() {
    check(
        r#"
        let order = 0;
        function f(x) { return x; }
        const before = Reflect.getPrototypeOf(f);
        Reflect.defineProperty(f, "length", {
            get() { order = 1; Reflect.setPrototypeOf(f, null); return 3.8; }
        });
        Reflect.defineProperty(f, "name", {
            get() { order = order * 10 + 2; return "\uD800"; }
        });
        const g = f.bind(null, 5);
        if (Reflect.getPrototypeOf(g) !== before || Reflect.getPrototypeOf(f) !== null) throw 1;
        if (g.length !== 2 || g.name !== "bound \uD800") throw 2;
        order * 10 + g();
        "#,
        Value::Number(125.0),
    );
}

/// A Proxy may run another bind while reporting its length descriptor.
/// Resumption keeps the outer target and skips Get if the descriptor is absent.
#[test]
fn bind_during_structure_query() {
    check(
        r#"
        let seen = "", inner;
        const reason = {}, bind = Function.prototype.bind;
        function h(a, b) { return a - b; }
        const proxy = new Proxy(x => x + 1, {
            getPrototypeOf() { seen += "p"; return null; },
            getOwnPropertyDescriptor(t, k) {
                if (k !== "length") throw reason;
                seen += "d";
                inner = h.bind(null, 9);
            },
            get(t, k, receiver) {
                if (k !== "name" || receiver !== proxy) throw reason;
                seen += "n";
                if (seen.length > 3) throw reason;
                return inner.name;
            }
        });
        const outer = bind.call(proxy, null, 4);
        if (outer.name !== "bound bound h" || outer.length !== 0 ||
            Object.getPrototypeOf(outer) !== null || outer() !== 5 ||
            inner.length !== 1 || inner(5) !== 4) throw 1;
        let caught;
        try { bind.call(proxy); } catch (e) { caught = e; }
        seen === "pdnpdn" && caught === reason;
        "#,
        Value::Boolean(true),
    );
}

/// Ordinary instance checks on a bound function delegate even primitive
/// operands to the target's custom handler after resolving its getter.
#[test]
fn bound_instance_method() {
    check(
        r#"
        function C() {}
        const b = C.bind(null);
        let order = 0;
        Reflect.defineProperty(C, Symbol.hasInstance, {
            get() {
                if (this !== C) throw 1;
                order = 1;
                return function(x) { if (this !== C) throw 2; order = order * 10 + x; return 1; };
            }
        });
        if (!b[Symbol.hasInstance](3)) throw 3;
        order;
        "#,
        Value::Number(13.0),
    );
}

/// Hundreds of nested bindings use just one forwarding frame and one
/// target frame in addition to the script. The first receiver still wins.
#[test]
fn deep_bound_chain() {
    let source = r#"
        function f(n) { "use strict"; return this + n; }
        let b = f.bind(3, 4);
        for (let i = 0; i < 256; i++) b = b.bind(42);
        b();
    "#;
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(3));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
}

/// The argument list is read before new.target.prototype. Replacing that
/// property in the getter cannot change the prototype of this instance.
#[test]
fn construct_reads_prototype_once() {
    check(
        r#"
        let order = 0;
        function C(a, b) {
            if (new.target !== alternate || a !== first || b !== alternate) throw 1;
            order = order * 10 + 5;
        }
        const alternate = C.bind(null);
        const first = {};
        Reflect.defineProperty(alternate, "prototype", {
            configurable: true,
            get() {
                if (this !== alternate) throw 2;
                order = order * 10 + 4;
                Reflect.defineProperty(this, "prototype", {value: {}});
                return first;
            }
        });
        const args = {
            get length() { order = 1; return 2; },
            get 0() { order = order * 10 + 2; return first; },
            get 1() { order = order * 10 + 3; return alternate; }
        };
        const instance = Reflect.construct(C, args, alternate);
        if (Reflect.getPrototypeOf(instance) !== first || alternate.prototype === first) throw 3;
        order;
        "#,
        Value::Number(12345.0),
    );
}

/// An inherited getter can construct a second instance, throw the same
/// object to the caller, or return a primitive to select the realm default.
#[test]
fn construct_getter_completion() {
    check(
        r#"
        const marker = {};
        let entered = 0;
        let reads = 0;
        function C(value) { entered++; this.value = value; }
        const alternate = C.bind(null);
        Reflect.setPrototypeOf(alternate, {
            get prototype() {
                if (this !== alternate) throw 1;
                reads++;
                if (reads === 1) throw marker;
                if (reads === 2) return Reflect.construct(C, [12], alternate);
                return 7;
            }
        });
        try { Reflect.construct(C, [], alternate); throw 2; }
        catch (e) { if (e !== marker || entered !== 0) throw 3; }
        const outer = Reflect.construct(C, [34], alternate);
        const inner = Reflect.getPrototypeOf(outer);
        if (reads !== 3 || entered !== 2 || Reflect.getPrototypeOf(inner) !== Object.prototype) throw 4;
        inner.value * 100 + outer.value;
        "#,
        Value::Number(1234.0),
    );
}

/// A revoked new target can supply an object prototype from its active
/// trap. Only a primitive result requires consulting the target's realm.
#[test]
fn revoked_new_target() {
    check(
        r#"
        const proto = {}, log = [];
        function C(x, y) {
            log.push("body");
            this.n = x + y;
            this.target = new.target;
        }
        function alternate(value) {
            const pair = Proxy.revocable(C, {
                get(t, k) {
                    if (k !== "prototype") throw 1;
                    log.push(k);
                    pair.revoke();
                    return value;
                }
            });
            return pair.proxy;
        }
        const bound = C.bind(null, 3);
        const args = { length: 1, get 0() { log.push("arg"); return 5; } };
        const target = alternate(proto);
        const a = Reflect.construct(bound, args, target);
        if (Object.getPrototypeOf(a) !== proto || a.n !== 8 || a.target !== target) throw 2;
        let rejected = false;
        try { Reflect.construct(bound, args, alternate(null)); }
        catch (e) { rejected = e instanceof TypeError; }
        rejected && log.join() === "arg,prototype,body,arg,prototype";
        "#,
        Value::Boolean(true),
    );
}

/// Spread captures the callee before the arguments, caches next once,
/// preserves the receiver and stops reading values when done is true.
#[test]
fn spread_order() {
    check(
        r#"
        let n = 0;
        const o = {
            get f() {
                n = 1;
                return function(a,b,c) {
                    if (this !== o || a !== 2 || b !== 3 || c !== 4) throw 1;
                    return n;
                };
            }
        };
        const it = {};
        it[Symbol.iterator] = function() {
            n = n * 10 + 3;
            let i = 0;
            return {
                get next() {
                    n = n * 10 + 4;
                    return function() {
                        n = n * 10 + 5;
                        if (i++) return {done: true, get value() { throw 2; }};
                        return {get value() { n = n * 10 + 6; return 3; }};
                    };
                }
            };
        };
        (o.f)((n = n * 10 + 2, 2), ...it, (n = n * 10 + 7, 4));
        "#,
        Value::Number(12_345_657.0),
    );
}

/// Nested spread calls retain separate lists. Construction, forwarding
/// and empty spreads preserve new.target and the arguments' identities.
#[test]
fn spread_invocations() {
    check(
        r#"
        function pair(a,b) { return [a,b]; }
        function C(a,b,c,d) {
            if (new.target !== C) throw 1;
            this.sum = a + b * 10 + c * 100 + d * 1000;
        }
        new C(1, ...pair(...[2],3), ...[], 4).sum;
        "#,
        Value::Number(4321.0),
    );
    check(
        r#"
        function f(x) { "use strict"; return this === x; }
        const receiver = {};
        f.call(...[receiver], ...[receiver]);
        "#,
        Value::Boolean(true),
    );
    check("function f(x) { return x; } f(...[]);", Value::Undefined);
}

/// Nullish optional calls skip iteration. Invalid callees still evaluate
/// arguments, and iterator failure precedes a non-callable error.
#[test]
fn spread_abrupt() {
    check(
        r#"
        const bad = {};
        let n = 0;
        bad[Symbol.iterator] = function() { ++n; throw bad; };
        const missing = null;
        missing?.(...bad);
        try { missing(...bad, ++n); } catch (e) { if (e !== bad) throw 1; }
        try { new missing(...bad); } catch (e) { if (e !== bad) throw 2; }
        const f = x => { throw x; };
        try { f(...[bad]); } catch (e) { if (e === bad) ++n; }
        n;
        "#,
        Value::Number(3.0),
    );
}

/// Repeated staging, invocation and unwinding stay on the metered guest
/// stack even when hundreds of spread calls are live at once.
#[test]
fn deep_spread() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "const a = []; function f(n) { return n ? 1 + f(n-1,...a) : 0; } f(320);",
                Value::Number(320.0),
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Abrupt iterator steps propagate before later arguments or the call.
/// Spread never looks up the iterator's return method on these paths.
#[test]
fn spread_step_errors() {
    for step in [
        "throw reason",
        "return { get done() { throw reason; } }",
        "return { get value() { throw reason; } }",
    ] {
        let source = format!(
            "let reason={{}}, touched=false, caught=false;
             function f() {{ touched=true; }}
             let items={{
                [Symbol.iterator]() {{ return this; }},
                next() {{ {step} }},
                get return() {{ touched=true; }}
             }};
             try {{ f(...items, touched=true); }}
             catch(e) {{ caught=e===reason; }}
             caught && !touched;"
        );
        check(&source, Value::Boolean(true));
    }
}

/// Reentrant prototype lookups preserve the original call arguments
/// and destination across many guest constructors on a small native stack.
#[test]
fn deep_prototype_getter() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "
                let next=0, back=128;
                const token={};
                function C(i,t) {
                    if(i!==back-- || t!==token || new.target!==Alt)throw i;
                    this.n=i;
                }
                const Alt=C.bind(token,99);
                Reflect.defineProperty(Alt,'prototype',{get(){
                    if(this!==Alt) throw 2;
                    return ++next<=128 ? Reflect.construct(C,[next,token],Alt) : token;
                }});
                let p=Reflect.construct(C,[0,token],Alt), walked=0;
                while (p!==token) {
                    if(p.n!==walked++) throw 1;
                    p=Reflect.getPrototypeOf(p);
                }
                back===-1 && walked===129 && next===129;
                ",
                Value::Boolean(true),
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
