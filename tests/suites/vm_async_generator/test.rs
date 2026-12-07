//! Async generator operations through the embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source} {err:?}"));
    run(realm.execute(&code)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

fn jobs(realm: &Realm<'_, Local>, count: usize) {
    for i in 0..count {
        assert!(
            run(realm.run_next_job()).unwrap(),
            "missing job {i}/{count}"
        );
    }
    assert!(
        !run(realm.run_next_job()).unwrap(),
        "extra job after {count}"
    );
}

/// The generator owns a suspended frame. Its first request and its
/// return expression produce separate promise jobs and result objects.
#[test]
fn suspended_generator() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            execute(
                &realm,
                "var n=0;
            async function* g(){n=1; let sent=yield 2; return sent*2}
            var it=g(); n===0 && Object.getPrototypeOf(it)===g.prototype &&
                it[Symbol.asyncIterator]()===it"
            ),
            Value::Boolean(true)
        );
        assert_eq!(
            execute(&realm, "it.next(7).then(r=>{ if(!r.done) n=r.value }); n"),
            Value::Number(1.0)
        );
        jobs(&realm, 2);
        assert_eq!(
            execute(&realm, "it.next(21).then(r=>{if(r.done) n=r.value}); n"),
            Value::Number(2.0)
        );
        jobs(&realm, 2);
        assert_eq!(execute(&realm, "n"), Value::Number(42.0));
        execute(
            &realm,
            "it.next(11).then(r=>n=r.done && r.value===undefined)",
        );
        jobs(&realm, 1);
        assert_eq!(execute(&realm, "n"), Value::Boolean(true));
    }
}

/// Requests submitted to a still-running body wait in order. The next
/// request enters the body before the preceding consumer reaction runs.
#[test]
fn requests_while_awaiting() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "
        let resume, gate=new Promise(resolve=>resume=resolve), log=0, stage=0;
        async function* g(){stage=1; stage=yield gate; let last=yield 7; return last}
        let it=g();
        it.next().then(r=>{if(stage===2 && !r.done) log=r.value});
        it.next(2).then(r=>{if(!r.done)log=log*10+r.value});
        it.next(3).then(r=>{if(r.done)log=log*10+r.value});
        it.next(4).then(r=>{if(r.done && r.value===undefined)log=log*10+4});
        stage"
        ),
        Value::Number(1.0)
    );
    jobs(&realm, 0);
    execute(&realm, "resume(5)");
    jobs(&realm, 7);
    assert_eq!(execute(&realm, "log"), Value::Number(5734.0));
}

/// A return before first entry skips the entire body. Later requests
/// wait behind its operand, including another asynchronous return.
#[test]
fn unstarted_return_and_drain() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        let resume, gate=new Promise(r=>resume=r), n=0, token={};
        async function* g(){n=-100; yield 0}
        let it=g();
        it.return(gate).then(r=>{if(r.done)n=n*10+r.value});
        it.next().then(r=>{if(r.done && r.value===undefined)n=n*10+2});
        it.throw(token).then(null,e=>{if(e===token)n=n*10+3});
        it.return(Promise.resolve(4)).then(r=>{if(r.done)n=n*10+r.value})",
    );
    jobs(&realm, 0);
    execute(&realm, "resume(1)");
    jobs(&realm, 6);
    assert_eq!(execute(&realm, "n"), Value::Number(1234.0));
    execute(
        &realm,
        "it.return(Promise.reject(5)).then(null,e=>n=n*10+e)",
    );
    jobs(&realm, 2);
    assert_eq!(execute(&realm, "n"), Value::Number(12345.0));
}

/// A rejected return argument throws at the original yield. A later
/// successful return enters finally and survives the yield in that body.
#[test]
fn returned_rejection() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        let n=0;
        async function* g(){
            try { yield 1 }
            catch(e){yield e}
            finally{yield 3}
        }
        let it=g(); it.next()",
    );
    jobs(&realm, 1);
    execute(
        &realm,
        "
        it.return(Promise.reject(2)).then(r=>{if(!r.done)n=r.value});
        it.return(4).then(r=>{if(!r.done)n=n*10+r.value});
        it.next().then(r=>{if(r.done)n=n*10+r.value})",
    );
    jobs(&realm, 7);
    assert_eq!(execute(&realm, "n"), Value::Number(234.0));
}

/// Parameters throw synchronously. Wrong-brand calls and an unstarted
/// throw reject promises without invoking the body or throwing to callers.
#[test]
fn rejection_boundaries() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(
            &realm,
            "
        let n=0, token={};
        function fail(){throw token}
        async function* g(a=fail()){n=-10}
        try {g()} catch(e) {if(e===token) n=1}
        const it=g(1), sync=(function*(){})();
        function wrong(e){if(e.name==='TypeError') n++ }
        it.next.call(1).then(null,wrong);
        it.throw.call({}).then(null,wrong);
        it.return.call(sync).then(null,wrong);
        it.throw(token).then(null,e=>{if(e===token)n++});
        it.next().then(r=>{if(r.done && r.value===undefined)n++});
        n"
        ),
        Value::Number(1.0)
    );
    jobs(&realm, 5);
    assert_eq!(execute(&realm, "n"), Value::Number(6.0));
}

/// Resolving a result performs an observable then lookup. A getter
/// may enqueue the next request while the previous one completes.
#[test]
fn reentrant_result_getter() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        let n=0;
        const it=(async function*(){return yield 2})();
        Object.defineProperty(Object.prototype,'then',{get(){
            if(this.done===false){
                n=1;
                it.next(3).then(r=>{if(r.done)n=n*10+r.value});
            }
        }});
        it.next().then(r=>n=n*10+r.value)",
    );
    jobs(&realm, 4);
    assert_eq!(execute(&realm, "n"), Value::Number(123.0));
}

/// An async delegate awaits method results, preserving the nested value.
/// A rejected injected return calls throw at the pending yield site.
#[test]
fn async_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        const value=Promise.resolve(8), token={}, seen={};
        const inner={
            [Symbol.asyncIterator](){return this},
            next(){return Promise.resolve({done:false,value})},
            throw(e){if(e===token) seen.thrown=true; return {value:4}},
            return(n){seen.input=n; return {done:true,value:6}}
        };
        const it=(async function*(){yield* inner})();
        it.next().then(r=>seen.first=r.value===value && !r.done);
        it.return(Promise.reject(token)).then(r=>seen.second=r.value===4 && !r.done);
        it.return(Promise.resolve(5)).then(r=>seen.last=r.value===6 && r.done)",
    );
    jobs(&realm, 8);
    assert_eq!(
        execute(
            &realm,
            "seen.first&&seen.thrown&&seen.second&&seen.input===5&&seen.last"
        ),
        Value::Boolean(true)
    );
}

/// A synchronous failure resolving a completed generator's return
/// rejects that request before releasing any later request.
#[test]
fn abrupt_drain() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        let n=0, token={}, it=(async function*(){throw 99})();
        let p=Promise.resolve(1);
        Object.defineProperty(p,'constructor',{get(){
            it.next().then(r=>{if(r.done)n=n*10+4});
            throw token;
        }});
        it.return(p).then(null,e=>{if(e===token)n=n*10+2})",
    );
    jobs(&realm, 2);
    assert_eq!(execute(&realm, "n"), Value::Number(42.0));
}

/// The live request and its ready await job share one quota. Exhaustion
/// bypasses guest handlers. Removing both permits another request.
#[test]
fn job_quota() {
    let source = "let it=(async function*(){try{yield 1;yield 2} catch(e){return 3}})();
        try{it.next()} catch(e){}";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for n in [0, 1] {
            policy.set(Resource::Jobs, Limit::Finite(n));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
        }
        policy.set(Resource::Jobs, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&code)).unwrap();
        jobs(&realm, 1);
        execute(&realm, "var seen; it.next().then(r=>seen=r.value)");
        jobs(&realm, 2);
        assert_eq!(execute(&realm, "seen"), Value::Number(2.0));
    }
}

/// A deep chain of async delegates parks one activation per generator.
/// Successive jobs propagate a result without recursive native calls.
#[test]
fn nested_delegates() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(
                &realm,
                "var n=0; async function* f(x){
            if(x===0)yield 42;
            else yield* f(x-1);
        }
        var it=f(256); it.next().then(r=>n=r.value)",
            );
            jobs(&realm, 258);
            assert_eq!(execute(&realm, "n"), Value::Number(42.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The sync iterator adapter, async generator and native array factory
/// each resume from their own jobs while retaining callback arguments.
#[test]
fn array_factory_with_delegation() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        async function* g(){yield* [Promise.resolve(3),4]}
        let value=0;
        Array.fromAsync(g(),async x=> x+await 1)
            .then(a=>value=a.length===2 && a[0]*10+a[1])",
    );
    drain(&realm);
    assert_eq!(execute(&realm, "value"), Value::Number(45.0));
}

/// Early exit waits for the generator's finalizer before advancing the
/// consumer. A dynamic constructor reads the same global trace.
#[test]
fn for_await_close() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "
        let trace=0;
        let constructor=(async function*(){}).constructor;
        let g=constructor('try{yield 1}finally{trace=trace*10+await 2}');
        async function consume(){
          for await (let x of g()){
            trace=x;
            break;
          }
          trace=trace*10+3;
        }
        consume()",
    );
    drain(&realm);
    assert_eq!(execute(&realm, "trace"), Value::Number(123.0));
}

fn drain(realm: &Realm<'_, Local>) {
    for _ in 0..64 {
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    panic!("jobs failed to drain")
}

/// A rejected return at an async yield* is a throw resumption. An array
/// iterator has no throw method, so the sync adapter rejects with `TypeError`.
#[test]
fn rejected_return_to_sync_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "let seen=false, it=(async function*(){yield* [1,2]})();
         it.next();
         it.return(Promise.reject(3)).then(null,e=>{ seen=e instanceof TypeError; });",
    );
    drain(&realm);
    assert_eq!(execute(&realm, "seen"), Value::Boolean(true));
}

/// With an async generator delegate the injected throw reaches its body
/// and preserves the rejection reason by identity.
#[test]
fn rejected_return_to_async_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        "let seen=false, token={};
         async function* child(){yield 1; return 2}
         let it=(async function*(){return yield* child()})();
         it.next();
         it.return(Promise.reject(token)).then(null,e=>{ seen=e===token; });",
    );
    drain(&realm);
    assert_eq!(execute(&realm, "seen"), Value::Boolean(true));
}
