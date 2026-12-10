//! Tail position calls through the public compiler and VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{
    Builder, Function, FunctionId, FunctionKind, Instruction, Layout, Register, Sections, Target,
};
use jillclimb_interpreter::{
    Budget, CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value,
    compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Ordinary returns reuse private scopes, including nested lexical
/// blocks. A closure or mapped argument still keeps its own bindings.
#[test]
fn synchronous_calls_reuse_only_unescaped_scopes() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let setup = "
        function add(a, b) { const r = a + b; return r; }
        function invoke(n) { if (n) { let x = add(n, 1); return x + n; } }
        function capture(a) { return () => ++a; }
        function mapped(a) { return arguments; }
        const f = capture(11), args = mapped(7);
        invoke(6);";
    let setup = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(13.0));
    let work = "
        for (var i = 0; i < 2000; ++i) if (invoke(6) !== 13) throw 1;
        f() + args[0];";
    let p = run(compile(&Local, work, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&p)).unwrap(), Value::Number(19.0));
    let used = realm.used(Resource::MemoryBytes).unwrap();
    assert_eq!(run(realm.execute(&p)).unwrap(), Value::Number(20.0));
    assert_eq!(realm.used(Resource::MemoryBytes).unwrap(), used);
}

/// Returning from a caller must preserve scopes kept by its callees,
/// even when their first read happens in a later job.
#[test]
fn nested_calls_can_retain_or_suspend_their_bindings() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let source = "
        function held(x) { return () => ++x; }
        function* sequence(x) { yield ++x; return ++x; }
        async function after(x) { await 0; return ++x; }
        function start(x) {
            const f = held(x), g = sequence(x), p = after(x);
            return {f, g, p};
        }
        function local(x) { return x * x; }
        const a = start(3), b = start(7);
        local(900);
        Promise.all([a.p, b.p]).then(v =>
            v[0] === 4 && v[1] === 8 && a.f() === 4 && b.f() === 8 &&
            a.g.next().value === 4 && b.g.next().value === 8 &&
            a.g.next().value === 5 && b.g.next().value === 9);";
    let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let Value::Object(promise) = run(realm.execute(&p)).unwrap() else {
        panic!("expected a promise");
    };
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(
        realm.promise_result(promise).unwrap(),
        Some(Value::Boolean(true))
    );
}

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

/// A lexical loop can tail-call through 100,000 strict returns without
/// growing the guest stack. The final value and effect arrive exactly once.
#[test]
fn lexical_loop_tail_return() {
    let source = "'use strict';
        let exits = 0;
        const last = (function f(n) {
            if (n < 0) { ++exits; return n }
            for (let k = 3; ;) return f(n - k)
        })(299998);
        last === -2 && exits === 1";
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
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

fn caller(end: Target, later: bool) -> Program<Vec<u8>> {
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let options = CompileOptions::default();
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 8,
    };
    let sections = Sections {
        functions: 2,
        ..Sections::default()
    };
    let (mut builder, mut guard) = run(Builder::with_sections(
        &Local,
        &mut budget,
        "",
        options,
        layout,
        sections,
    ))
    .unwrap();
    for entry in [Target(2), Target(6)] {
        builder
            .function(Function {
                kind: FunctionKind::Normal,
                strict: true,
                entry,
                registers: 2,
                length: 1,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
    }
    let r = Register(0);
    for instruction in [
        Instruction::Closure {
            dst: r,
            function: FunctionId(0),
        },
        Instruction::Return { src: r },
        Instruction::Handler {
            target: end,
            dst: r,
            scopes: 0,
        },
        Instruction::Argument { dst: r, index: 0 },
        Instruction::Call {
            dst: r,
            callee: r,
            count: 0,
        },
        Instruction::Return { src: r },
        if later {
            Instruction::Handler {
                target: Target(7),
                dst: r,
                scopes: 0,
            }
        } else {
            Instruction::Move { dst: r, src: r }
        },
        Instruction::Return { src: r },
    ] {
        builder.emit(instruction).unwrap();
    }
    let raw = run(builder.finish(&Local, &mut guard)).unwrap();
    run(import_cache(
        &Local,
        "",
        options,
        &policy,
        &mut export_cache(&raw),
    ))
    .unwrap()
}

/// On unwind, a call before the handler's exclusive end must still catch.
/// A later function's handler cannot intercept a call at or beyond that end.
#[test]
fn handler_bound_survives_import_and_restore() {
    let policy = Policy::default();
    let source = "(() => { throw 17 })";
    let thrower = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for end in [3, 4, 5] {
        for later in [false, true] {
            let code = caller(Target(end), later);
            assert_eq!(code.may_have_handler(Target(4)), end > 4 || later);
            let realm = Realm::new(&Local, &policy);
            let Value::Object(f) = run(realm.execute(&code)).unwrap() else {
                panic!("expected a function");
            };
            let args = [run(realm.execute(&thrower)).unwrap()];
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(encoding);
                let saved = realm.snapshot(&mut out).unwrap();
                let restored =
                    run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
                for current in [&realm, &restored] {
                    let result = run(current.call(f, Value::Undefined, &args));
                    if end > 4 {
                        assert_eq!(result.unwrap(), Value::Number(17.0));
                    } else {
                        assert!(matches!(
                            result,
                            Err(ExecutionError::Exception(Value::Number(17.0)))
                        ));
                    }
                }
            }
        }
    }
}

/// Plain mutual calls need constant live storage even with a finite
/// memory ceiling. Local writes and updates to older bindings stay distinct.
#[test]
fn private_parameters_take_bounded_space() {
    let source = "'use strict';
        let calls = 0;
        function f(n, v) {
            var next = n - 1;
            if (!n) return v + calls;
            calls = calls + 1;
            return g(next, v+1)
        }
        const g = (n, v) => n ? f(n-1, v+1) : v + calls;
        f";
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    policy.set(Resource::MemoryBytes, Limit::Finite(2 * 1024 * 1024));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let measure = |n: u32| {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(f) = run(realm.execute(&program)).unwrap() else {
            panic!("expected a function");
        };
        let args = [Value::Number(f64::from(n)), Value::Number(0.0)];
        let calls = n.div_ceil(2);
        assert_eq!(
            run(realm.call(f, Value::Undefined, &args)).unwrap(),
            Value::Number(f64::from(n + calls))
        );
        let state = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        state.budget().used(Resource::MemoryBytes)
    };
    assert_eq!(measure(16), measure(16_385));
}

/// A private chain of lexical or catch bindings can retire with a strict
/// frame. More transfers spend fuel without growing live storage.
#[test]
fn private_lexicals_take_bounded_space() {
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    policy.set(Resource::MemoryBytes, Limit::Finite(2 * 1024 * 1024));
    for body in [
        "let k = n - 1; return f(k)",
        "{ const k = n; { let i = k - 1; return f(i) } }",
        "for (let k = n; ;) return f(k - 1)",
        "try { throw n - 1 } catch (e) { return f(e) }",
    ] {
        let source = format!(
            "'use strict'; let calls = 0;
             function f(n) {{ if (!n) return calls; calls += 1; {body} }} f"
        );
        let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let measure = |n: u32| {
            let realm = Realm::new(&Local, &policy);
            let Value::Object(f) = run(realm.execute(&program)).unwrap() else {
                panic!("expected a function");
            };
            let n = Value::Number(f64::from(n));
            let result = run(realm.call(f, Value::Undefined, &[n]));
            assert_eq!(result.unwrap_or_else(|error| panic!("{body}: {error}")), n);
            let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            let budget = saved.budget();
            (
                budget.used(Resource::MemoryBytes),
                budget.used(Resource::Fuel),
            )
        };
        let short = measure(16);
        let long = measure(8_193);
        assert_eq!(short.0, long.0, "{body}");
        assert!(short.1 < long.1, "{body}");
    }
}

/// Selected activations export aliases of their block and catch bindings.
/// Retiring later activations leaves both captures intact across restore.
#[test]
fn retained_lexicals_survive_private_tail_calls() {
    let source = "'use strict';
        let read, inc, caught;
        function f(n) {
            if (!n) return;
            { let k = n;
              if (n === 21) { read = () => k; inc = () => ++k }
              try { throw k - 1 }
              catch (e) { if (e === 7) caught = () => e; return f(e) }
            }
        }
        f(256);
        (() => read() === 21 && inc() === 22 && read() === 22 && caught() === 7)";
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(3));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(f) = run(realm.execute(&program)).unwrap() else {
            panic!("expected a function");
        };
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        for current in [&realm, &restored] {
            assert_eq!(
                run(current.call(f, Value::Undefined, &[])).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

/// Escapes through older objects, eval, nested callbacks and a suspended
/// generator retain the same identities in both snapshot encodings.
#[test]
fn exposed_parameters_survive_later_calls() {
    let source = "'use strict';
        let box = {}, alias, other, gen;
        Object.defineProperty(globalThis, 'capture', { set(x) { box.setter = () => x } });
        function* delayed(f) { yield 1; return f() }
        function keep(callback) { other = callback }
        function plain(n) { if (n) return plain(n-1); return 0 }
        function f(n) {
            if (n === 7) { box.f = () => ++n; alias = () => n }
            if (n === 6) keep(() => n);
            if (n === 5) { gen = delayed(() => n); gen.next() }
            if (n === 3) capture = n;
            if (n) return f(n-1);
            return plain(128);
        }
        const dynamic = n => {
            if (n === 4) eval('box.g = () => n');
            if (n) return dynamic(n-1);
            return f(12);
        };
        dynamic(12);
        (() => box.f() === 8 && alias() === 8 && other() === 6 &&
            gen.next().value === 5 && box.g() === 4 && box.setter() === 3)";
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(8));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(f) = run(realm.execute(&program)).unwrap() else {
            panic!("expected a function");
        };
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        for current in [&realm, &restored] {
            assert_eq!(
                run(current.call(f, Value::Undefined, &[])).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

/// An expired inner catch cannot hide an outer handler. Keep the
/// protected caller's frame and reuse only the callee's strict tail frame.
#[test]
fn nested_handler_protects_return() {
    let source = "'use strict';
        function tail(n) {
            if (n) return tail(n - 1);
            throw 31;
        }
        function caller() {
            try {
                try { throw 1 } catch { return tail(16) }
            } catch (e) { return e + 1 }
        }
        caller()";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(3));
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            Value::Number(32.0)
        );
        policy.set(Resource::Frames, Limit::Finite(2));
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}
