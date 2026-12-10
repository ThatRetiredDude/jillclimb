//! Observable job ordering and suspension of asynchronous cleanup.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Waker};
use std::thread;

use jillclimb_host::{Local, Wakes, poll, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource, SnapshotError,
    Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap()
}

/// Disposed receivers return independent fulfilled promises. An invalid
/// brand rejects asynchronously without throwing into the caller.
#[test]
fn brand_and_repeat() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        const a = new AsyncDisposableStack(), b = new DisposableStack();
        let n = 0;
        const p = a.disposeAsync(), q = a[Symbol.asyncDispose]();
        p.then(v => { if (v === undefined) n++; });
        a.disposeAsync.call(b).catch(e => { if (e instanceof TypeError) n++; });
        p !== q && a.disposed && !b.disposed && n === 0
    "#
        ),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "n"), Value::Number(2.0));
}

/// A direct throw continues synchronously, while a sync fallback throw
/// becomes an awaited rejection. Each later error suppresses its predecessor.
#[test]
fn rejected_cleanup() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        const s = new AsyncDisposableStack(), x = {};
        let n = 0, error;
        s.use(null);
        s.defer(() => { n = n*10+1; throw 1; });
        s.use({[Symbol.dispose]() {n=n*10+2; throw x;}});
        s.adopt(3, v => { n = v; throw undefined; });
        s.disposeAsync().catch(e => { error=e; });
        s.disposed && n === 32 && error === undefined
    "#
        ),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, "n === 321 && error === undefined"),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(
            &realm,
            r#"
       error instanceof SuppressedError && error.error === 1 &&
         error.suppressed instanceof SuppressedError &&
         error.suppressed.error === x && error.suppressed.suppressed === undefined
    "#
        ),
        Value::Boolean(true)
    );
}

/// Multiple nullish resources impose one await. A synchronous throw
/// alone does not satisfy it. Repeated disposal has no such delay.
#[test]
fn placeholders() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        r#"
        const s=new AsyncDisposableStack(); let n=0;
        s.use(null); s.defer(() => {throw 2}); s.use(undefined);
        s.disposeAsync().catch(x=>{n=n*10+x});
        s.disposeAsync().then(()=>{n=1});
    "#,
    );
    for value in [0.0, 1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "n"), Value::Number(value));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A throwing Promise constructor getter completes Await abruptly.
/// Cleanup continues before returning to the caller.
#[test]
fn resolution_throw() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        const s = new AsyncDisposableStack(), x = {}, p = Promise.resolve(0);
        let stage = 0, caught;
        Object.defineProperty(p, "constructor", { get() { stage++; throw x; } });
        s.defer(() => { stage++; throw 1; });
        s.defer(() => p);
        s.use(null);
        s.disposeAsync().catch(e => { caught = e; });
        stage === 2 && caught === undefined
    "#
        ),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, "caught.error === 1 && caught.suppressed === x"),
        Value::Boolean(true)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A queue limit of zero aborts outside guest exception handling.
/// Nested asynchronous cleanups use a bounded native stack when permitted.
#[test]
fn job_quota_and_native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
            const s = new AsyncDisposableStack();
            let last = s, n=0;
            for (let i=0; i<100; ++i) last=last.use(new AsyncDisposableStack());
            last.use(null);
            try { s.disposeAsync().then(()=>{n=1}); } catch(e) { n=-1; }
            n
        "#;
            let mut policy = Policy::permissive();
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            policy.set(Resource::Jobs, Limit::Finite(1));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(0.0));
            for _ in 0..102 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(eval(&realm, "n"), Value::Number(1.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Waiting to export a suspended cleanup leaves both the writer and the
/// job queue alone. The last cleanup job wakes the waiter, and the next
/// reaction runs exactly once in both the original and restored realm.
#[test]
fn pending_cleanup() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            eval(
                &realm,
                r#"
                const s = new AsyncDisposableStack(), gate = Promise.withResolvers();
                let moved, trace = "", result;
                s.use({[Symbol.dispose]() {
                    trace += "s";
                    return {get then() {throw 99;}};
                }});
                s.adopt(gate.promise, p => {trace += "p"; return p;});
                s.use({get [Symbol.asyncDispose]() {
                    moved = s.move();
                    result = moved.disposeAsync();
                    return () => {trace += "late";};
                }});
                result.then(() => {trace += "!";});
                "#,
            );
            assert_eq!(
                eval(&realm, "s.disposed && moved.disposed && trace === 'p'"),
                Value::Boolean(true)
            );
            assert!(!run(realm.run_next_job()).unwrap());
            let refuse_export = || {
                let mut image = Output::new(encoding);
                assert!(matches!(
                    realm.snapshot(&mut image),
                    Err(SnapshotError::Fault(Fault::Unsupported))
                ));
                assert!(image.bytes().is_empty());
            };
            refuse_export();
            let mut image = Output::new(encoding);
            assert!(poll(realm.wait_snapshot(&mut image)).is_pending());
            assert!(image.bytes().is_empty());
            let checkpoint = {
                let wakes = Arc::new(Wakes::default());
                let waker = Waker::from(Arc::clone(&wakes));
                let mut cx = Context::from_waker(&waker);
                let mut wait = pin!(realm.wait_snapshot(&mut image));
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                assert_eq!(wakes.0.load(SeqCst), 0);
                eval(&realm, "gate.resolve()");
                refuse_export();
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(eval(&realm, "trace === 'ps'"), Value::Boolean(true));
                refuse_export();
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                let before = wakes.0.load(SeqCst);
                assert!(run(realm.run_next_job()).unwrap());
                assert!(wakes.0.load(SeqCst) > before);
                run(wait).unwrap()
            };
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            for active in [&realm, &restored] {
                assert!(run(active.run_next_job()).unwrap());
                assert!(!run(active.run_next_job()).unwrap());
                assert_eq!(eval(active, "trace === 'ps!'"), Value::Boolean(true));
            }
        }
    }
}

/// Cleanup captures the first thenable settlement. A later resolve and throw
/// cannot erase its rejection or the earlier synchronous exception.
#[test]
fn thenable_after_throw() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            eval(
                &realm,
                r#"
            let trace = "", error;
            const s = new AsyncDisposableStack(), a = {}, b = {};
            s.adopt(a, v => ({ get then() {
                trace += "g";
                return function (resolve, reject) {
                    trace += "h";
                    reject(v);
                    resolve(0);
                    throw 1;
                };
            } }));
            s.defer(() => { trace += "d"; throw b; });
            s.disposeAsync().catch(e => { trace += "e"; error = e; });
            s.disposeAsync().then(() => { trace += "r"; });
            s.disposed && trace === "dg"
        "#
            ),
            Value::Boolean(true)
        );
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &realm,
                r#"
            trace === "dghre" && error instanceof SuppressedError &&
            error.error === a && error.suppressed === b
        "#
            ),
            Value::Boolean(true)
        );
    }
}

/// A live module retains the stack method selected by await using.
/// Its body error survives both stack failures and suspension.
#[test]
fn module_closes_captured_stack() {
    let source = r"
        const x = globalThis.x = {body:{}, early:{}, late:{}, trace:'', ok:false};
        try {
            await using stack = new AsyncDisposableStack();
            x.stack = stack;
            stack.defer(() => { x.trace+='F'; throw x.early; });
            stack.adopt(x.late, reason => { x.trace+='L'; return Promise.reject(reason); });
            Object.defineProperty(stack, Symbol.asyncDispose, { value(){ x.trace+='?'; } });
            await 0;
            x.trace += 'B';
            throw x.body;
        } catch (e) {
            x.ok = e instanceof SuppressedError && e.suppressed === x.body &&
                e.error instanceof SuppressedError &&
                e.error.error === x.early && e.error.suppressed === x.late;
            x.trace += 'C';
        }
        export { x }
    ";
    let options = CompileOptions {
        goal: Goal::Module,
        ..CompileOptions::default()
    };
    let program = run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap();
    let next_job = |realm: &Realm<'_, Local>| run(pin!(realm.run_next_job())).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codec in [Encoding::Fixed, Encoding::Varint] {
            // Save before calling the captured method or after the stack
            // settles, when the module's rejection handler is queued.
            for prefix in [0, 2] {
                let realm = Realm::new(&Local, &policy);
                let Value::Object(result) = run(pin!(realm.execute(&program))).unwrap() else {
                    panic!("expected a module promise");
                };
                assert_eq!(
                    eval(&realm, "x.trace==='' && !x.stack.disposed"),
                    Value::Boolean(true)
                );
                for _ in 0..prefix {
                    assert!(next_job(&realm));
                }
                let mut image = Output::new(codec);
                let checkpoint = run(realm.wait_snapshot(&mut image)).unwrap();
                let restored = run(pin!(Realm::restore(
                    &Local,
                    &Policy::permissive(),
                    &checkpoint,
                    &mut image.input()
                )))
                .unwrap();
                for current in [&realm, &restored] {
                    for check in [
                        "x.stack.disposed && x.trace==='BL'",
                        "!x.ok && x.trace==='BLF'",
                        "x.ok && x.trace==='BLFC'",
                    ]
                    .into_iter()
                    .skip(prefix)
                    {
                        assert!(next_job(current));
                        assert_eq!(eval(current, check), Value::Boolean(true), "{check}");
                        assert_eq!(current.promise_result(result).unwrap(), None);
                    }
                    assert!(next_job(current));
                    assert_eq!(
                        current.promise_result(result).unwrap(),
                        Some(Value::Undefined)
                    );
                    assert!(!next_job(current));
                    assert!(!current.has_unhandled_rejection().unwrap());
                }
                let mut original = Output::new(codec);
                let mut recovered = Output::new(codec);
                let left = realm.snapshot(&mut original).unwrap();
                let right = restored.snapshot(&mut recovered).unwrap();
                assert!(
                    original.bytes() == recovered.bytes(),
                    "disposal snapshots differ"
                );
                assert_eq!(left.budget().policy(), right.budget().policy());
                for &resource in Resource::ALL {
                    assert_eq!(left.budget().used(resource), right.budget().used(resource));
                }
            }
        }
    }
}
