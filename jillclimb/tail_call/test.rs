//! Tail position calls through the public compiler and VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Strict tail calls transfer the pending return register across different
/// functions, receivers, control-flow joins and lexical depths.
#[test]
fn strict_returns() {
    for source in [
        "'use strict'; function f(n) { return n ? f(n-1) : 7 } f(128)",
        "'use strict'; let f = n => n ? (null ?? f?.(n-1)) : 7; f(128)",
        "'use strict'; let o = {a(n, x) {return n ? this.b(x, n-1) : x},
            b(x, n) {return (0, this.a(n, x))}}; o.a(128, 7)",
        "'use strict'; function f(n) { if (!n) return 7;
            try { throw n } catch (x) { return f(x-1) } } f(128)",
        "'use strict'; function f(n) { if (!n) return 7;
            try { return 8 } finally { return f(n-1) } } f(128)",
        "function f(n) { 'use strict'; return n ? eval(n-1) : 7 }
            globalThis.eval = f; f(128)",
        "'use strict'; function f(n) { if (n) return f(n-1); throw 7 }
            try { f(128) } catch (x) { x }",
    ] {
        let p = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        for mut policy in [Policy::default(), Policy::permissive()] {
            policy.set(Resource::Frames, Limit::Finite(2));
            let realm = Realm::new(&Local, &policy);
            let value = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert_eq!(value, Value::Number(7.0), "{source}");
        }
    }
}

/// Sloppy calls, post-call work and protected returns keep their frame.
/// A guest catch cannot intercept the frame limit.
#[test]
fn protected_calls() {
    for source in [
        "function f(n) { return n && f(n-1) } f(128)",
        "'use strict'; function f(n) { return n && 1 + f(n-1) } f(128)",
        "'use strict'; function f(n) { try { return n && f(n-1) } catch {} } f(128)",
        "'use strict'; function f(n) { try { return n && f(n-1) } finally {} } f(128)",
        "'use strict'; async function f(n) { return n && f(n-1) } f(128)",
    ] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Frames, Limit::Finite(8));
        let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(
            matches!(
                run(realm.execute(&p)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ),
            "{source}"
        );
    }
}

/// An apparent tail call cannot replace a constructor's receiver rules
/// or a generator's completion record.
#[test]
fn pending_completion() {
    let source = "'use strict';
        function answer() { return 7 }
        function empty() {}
        function Base() { this.n = 13; return answer() }
        class Derived extends Base { constructor() { super(); return empty() } }
        class Invalid extends Base { constructor() { super(); return answer() } }
        function* g() { return answer() }
        let rejected = false;
        try { new Invalid() } catch (e) { rejected = e instanceof TypeError }
        let result = g().next();
        rejected && result.done && result.value === 7 && (new Derived()).n === 13";
    let policy = Policy::default();
    let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&p)).unwrap(),
        Value::Boolean(true)
    );
}

/// Forwarding wrappers can hand off the original destination once their
/// last effect finishes. Getter and trap invocations still run in order.
#[test]
fn forwarded_calls() {
    for (call, effects) in [
        ("f.call(o, n-1)", 0),
        ("f.apply(o, {length: 1, get 0(){effects++;return n-1}})", 64),
        ("Reflect.apply(f, o, [n-1])", 0),
        ("b(...[n-1])", 0),
        ("p(n-1)", 64),
        ("q(n-1)", 64),
    ] {
        let source = format!(
            "'use strict'; let o = {{}}, effects = 0;
             function f(n) {{
                 if (this !== o) throw -1;
                 if (!n) return effects;
                 return {call};
             }}
             let b = f.bind(o), p = new Proxy(b, {{get apply(){{effects++}}}});
             let q = new Proxy(b, {{apply(t, x, args) {{effects++; return t(args[0])}}}});
             b(64)"
        );
        let mut policy = Policy::default();
        policy.set(Resource::Frames, Limit::Finite(5));
        let p = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{call}: {e}"));
        assert_eq!(value, Value::Number(f64::from(effects)), "{call}");
    }
}
