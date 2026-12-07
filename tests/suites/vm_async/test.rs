//! Promise job order and async guest calls through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

/// The caller receives a promise at the first await. Resuming a ready
/// operand and calling then are distinct, embedder-scheduled jobs.
#[test]
fn returned_promise() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "var n=0;
       async function f(x) { n=1; var v=await x; n=2; return v*2; }
       var p=f(21); p.then(v=>n=v); n"
        ),
        Value::Number(1.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(execute(&realm, "n"), Value::Number(2.0));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(execute(&realm, "n"), Value::Number(42.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Initialization and immediate body throws reject the returned promise
/// without throwing into the script that invoked the async function.
#[test]
fn rejected_calls() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "var result=0, token={};
        function fail(){throw token}
        async function f(x=fail()){throw x}
        f().then(null,e=>{if(e===token)result=1});
        f(2).then(null,e=>result=result*10+e); result"
        ),
        Value::Number(0.0)
    );
    for expected in [1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "result"), Value::Number(expected));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An awaited rejection reaches the enclosing catch. The pending return
/// then survives a second suspension in finally.
#[test]
fn awaited_finalizer() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "var n=0, token={};
        async function f() {
            try { await Promise.reject(token) }
            catch(e){ if (e===token) n=1; return 3 }
            finally { n=n*10 + await 2 }
        }
        f().then(v=>n=n*10+v)",
    );
    for expected in [1.0, 12.0, 123.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "n"), Value::Number(expected));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Await uses intrinsic Promise operations, ignoring public resolve and
/// then properties on the matching intrinsic promise.
#[test]
fn intrinsic_reactions() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "var v=0, p=Promise.resolve(19);
        function fail(){throw 0}
        p.then=fail; Promise.resolve=fail;
        (async ()=>{ v=await p; v+=await 23 })()",
    );
    for expected in [19.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "v"), Value::Number(expected));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A thenable is read before suspension, called by its adoption job,
/// and the resumed guest sees the first settlement only.
#[test]
fn thenable_assimilation() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "var v=0, obj={get then(){ v++;
        return function(resolve,reject){ v++; resolve(40); reject(9); }}};
        async function f(){ var n=await obj; v+=n } f(); v"
        ),
        Value::Number(1.0)
    );
    for expected in [2.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "v"), Value::Number(expected));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Separate retained activations and Promise jobs preserve the async
/// arrow's enclosing method receiver and captured parameter.
#[test]
fn async_lexical_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "var v=0, obj={n:2, async add(x) {
        var f = async y => this.n + (await y) + x;
        return await f(3);
    }}; obj.add(37).then(result=>v=result)",
    );
    for _ in 0..3 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(execute(&realm, "v"), Value::Number(42.0));
}

/// A ready operand requires a queued job even if the returned promise
/// is ignored. The guest cannot catch exhaustion in either preset.
#[test]
fn job_quota() {
    let source = "var n=0; async function f(){try{n=await 7}catch(e){n=-1}} f()";
    for mut policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        policy.set(Resource::Jobs, Limit::Finite(0));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        policy.set(Resource::Jobs, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&program)).unwrap();
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "n"), Value::Number(7.0));
    }
}

/// Each async function parks on its own promise. Nested activation and
/// later FIFO job delivery consume no recursive native stack frames.
#[test]
fn deep_async_calls() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(
                &realm,
                "var n; async function f(x){ return x ? 1+await f(x-1) : 0 }
            f(256).then(y=>n=y)",
            );
            for _ in 0..257 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(execute(&realm, "n"), Value::Number(256.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A throwing constructor getter on a branded promise fails during
/// `PromiseResolve`. The guest catches it before yielding to the caller.
#[test]
fn abrupt_promise_resolve() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "var p=Promise.resolve(0), token={}, seen=0;
        Object.defineProperty(p,'constructor',{get(){ throw token }});
        async function f() { try{await p} catch(e){ if(e===token) seen=40 }
            return 2 }
        f().then(n=>seen+=n); seen"
        ),
        Value::Number(40.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(execute(&realm, "seen"), Value::Number(42.0));
}

/// Independent callers await one initially dormant promise. Settlement
/// must resume both retained frames in registration order.
#[test]
fn dormant_reactions() {
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(f) = execute(
        &realm,
        "var ready, seen=0;
        var p=new Promise(resolve=>ready=resolve);
        async function f(x){seen = (await p) + seen*10+x}
        f",
    ) else {
        panic!("missing async function")
    };
    for n in [3.0, 1.0] {
        assert!(matches!(
            run(realm.call(f, Value::Undefined, &[Value::Number(n)])).unwrap(),
            Value::Object(_)
        ));
    }
    assert!(!run(realm.run_next_job()).unwrap());
    execute(&realm, "ready(1)");
    for n in [4.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "seen"), Value::Number(n));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}
