//! Public disposable stack effects and guest re-entry.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Registration captures the original method. Calls preserve receivers,
/// argument count and reverse order, including lexical cleanup.
#[test]
fn capture() {
    check(
        r#"
        let count = 0;
        let x = {
            [Symbol.dispose]() {
                if (this === x && arguments.length === 0) count = count * 10 + 1;
            }
        };
        {
            using s = new DisposableStack();
            if (s.use(null) !== null || s.use(x) !== x) throw 1;
            x[Symbol.dispose] = function () { throw 2; };
            if (s.adopt(x, function (v) {
                "use strict";
                if (this === undefined && v === x && arguments.length === 1) count = count * 10 + 2;
            }) !== x) throw 3;
            s.defer(function () {
                "use strict";
                if (s.disposed && this === undefined && arguments.length === 0) count = 3;
                s.dispose();
            });
        }
        count === 321
    "#,
    );
}

/// Each throw suppresses the preceding one through the original
/// intrinsic, including a thrown undefined. No action runs twice.
#[test]
fn suppressed() {
    check(
        r#"
        const s = new DisposableStack(), x = {}, saved = SuppressedError;
        let trace = 0, error;
        s.defer(function () { trace = trace * 10 + 1; throw x; });
        s.defer(function () { trace = trace * 10 + 2; throw 2; });
        s.defer(function () { trace = trace * 10 + 3; throw undefined; });
        SuppressedError = null;
        try { s.dispose(); } catch (e) { error = e; }
        s[Symbol.dispose]();
        trace === 321 && s.disposed && error instanceof saved && error.error === x &&
          error.suppressed instanceof saved && error.suppressed.error === 2 &&
          error.suppressed.suppressed === undefined
    "#,
    );
}

/// The getter runs after use captures the list. A move inside the getter
/// transfers that same list, including the pending registration.
#[test]
fn reentrant_move() {
    check(
        r#"
        Reflect.get = null;
        const s = new DisposableStack();
        let out, trace = 0;
        s.defer(function () { trace = trace * 10 + 1; });
        const resource = {
            get [Symbol.dispose]() {
                if (this !== resource) throw 1;
                out = s.move().move();
                out.defer(function () { trace = trace * 10 + 2; });
                return function () { trace = trace * 10 + 3; };
            }
        };
        if (s.use(resource) !== resource) throw 2;
        s.dispose();
        if (!s.disposed || out.disposed || trace !== 0) throw 3;
        out.dispose();
        trace === 321
    "#,
    );
    check(
        r#"
        const s = new DisposableStack();
        const x = { get [Symbol.dispose]() { s.dispose(); return function () { throw 1; }; } };
        s.use(x) === x && s.disposed && s.dispose() === undefined
    "#,
    );
}

/// Wrong brands fail before observing arguments. A disposed receiver
/// throws a `ReferenceError` before checking callback callability.
#[test]
fn brands() {
    check(
        r#"
        const s = new DisposableStack(), a = new AsyncDisposableStack();
        let n = 0;
        try { DisposableStack(); } catch (e) { if (e instanceof TypeError) n++; }
        try { a.use.call(s, null); } catch (e) { if (e instanceof TypeError) n++; }
        try { s.dispose.call(a); } catch (e) { if (e instanceof TypeError) n++; }
        try { s.use(1); } catch (e) { if (e instanceof TypeError) n++; }
        try { a.defer({}); } catch (e) { if (e instanceof TypeError) n++; }
        try { s.adopt(1); } catch (e) { if (e instanceof TypeError) n++; }
        a.move();
        try { a.defer(1); } catch (e) { if (e instanceof ReferenceError) n++; }
        try { a.use(null); } catch (e) { if (e instanceof ReferenceError) n++; }
        try { a.move(); } catch (e) { if (e instanceof ReferenceError) n++; }
        a.disposed && !s.disposed && n === 9
    "#,
    );
}

/// Async registration falls back only on a nullish method. It propagates
/// getter throws and rejects non-callables without reading the sync symbol.
#[test]
fn async_lookup() {
    check(
        r#"
        const s = new AsyncDisposableStack();
        let n = 0, rejected, thrown;
        const x = {
            get [Symbol.asyncDispose]() { n++; return null; },
            get [Symbol.dispose]() { n++; return function () {}; }
        };
        if (s.use(x) !== x || s.use(undefined) !== undefined) throw 1;
        const y = {
            [Symbol.asyncDispose]: 0,
            get [Symbol.dispose]() { n++; }
        };
        try { s.use(y); } catch (e) { rejected = e instanceof TypeError; }
        try { s.use({ get [Symbol.asyncDispose]() { throw x; } }); }
        catch (e) { thrown = e; }
        n === 2 && rejected && thrown === x && !s.disposed
    "#,
    );
}

/// Construction uses the new target. Move creates a fresh intrinsic
/// instance without reading the source object's constructor.
#[test]
fn prototype() {
    check(
        r#"
        function Target() {}
        const x = Reflect.construct(DisposableStack, [], Target);
        x.constructor = null;
        const moved = DisposableStack.prototype.move.call(x);
        Object.getPrototypeOf(x) === Target.prototype &&
          Object.getPrototypeOf(moved) === DisposableStack.prototype && !moved.disposed
    "#,
    );
}

/// Nested disposal uses guest frames on a small native stack. Re-enabling
/// a frame quota aborts outside JavaScript catch handling.
#[test]
fn nested_cleanup() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
            const root = new DisposableStack();
            let top = root, n = 0;
            for (let i = 0; i < 160; ++i) top = top.use(new DisposableStack());
            top.defer(function () { n++; });
            try { root.dispose(); } catch (e) { n = -1; }
            n
        "#;
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
                Value::Number(1.0)
            );
            policy.set(Resource::Frames, Limit::Finite(12));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
