//! Observe async iterator operations through the public VM and job queue.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Builder, Constant, Instruction, Layout, Register, Text};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_policy::Budget;
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compile {source}: {error}"));
    run(realm.execute(&code)).unwrap_or_else(|error| panic!("execute {source}: {error}"))
}

// ECMAScript does not expose the adapter object directly. This trusted,
// verified module reads i.next once and exposes its adapter as w. Guest
// scripts can then exercise all three methods and advance one job at a time.
fn wrap(realm: &Realm<'_, Local>, setup: &str) {
    eval(realm, setup);
    let mut budget = Budget::new(&Policy::default());
    let options = CompileOptions {
        goal: Goal::Module,
        ..CompileOptions::default()
    };
    let layout = Layout {
        registers: 2,
        constants: 3,
        instructions: 6,
    };
    let (mut code, mut reservation) = run(Builder::with_text(
        &Local,
        &mut budget,
        "",
        options,
        layout,
        6,
    ))
    .unwrap();
    for unit in "iwnext".encode_utf16() {
        code.unit(unit).unwrap();
    }
    let source = code
        .constant(Constant::String(Text { start: 0, len: 1 }))
        .unwrap();
    let wrapper = code
        .constant(Constant::String(Text { start: 1, len: 1 }))
        .unwrap();
    let key = code
        .constant(Constant::String(Text { start: 2, len: 4 }))
        .unwrap();
    let object = Register(0);
    let next = Register(1);
    for op in [
        Instruction::LoadName {
            dst: object,
            name: source,
            strict: false,
        },
        Instruction::LoadConstant {
            dst: next,
            constant: key,
        },
        Instruction::GetProperty {
            dst: next,
            object,
            key: next,
        },
        Instruction::AsyncFromSync {
            dst: object,
            iterator: object,
            next,
        },
        Instruction::StoreName {
            name: wrapper,
            src: object,
            strict: true,
        },
        Instruction::Return { src: object },
    ] {
        code.emit(op).unwrap();
    }
    let module = run(code.finish(&Local, &mut reservation)).unwrap();
    run(realm.execute(&module)).unwrap();
}

/// A completed synchronous result still reads value and waits for it.
/// The original Promise resolver and the captured next survive mutation.
#[test]
fn completed_value() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r#"
           let log=0, d=Promise.withResolvers(), w, i={};
           i.next=function(v){
             if(this!==i || v!==42) throw 1;
             log=1;
             return {
               get done(){ log=log*10+2; return true; },
               get value(){ log=log*10+3; return d.promise; }
             };
           };
        "#,
        );
        assert_eq!(
            eval(
                &realm,
                r#"
           let ok=false;
           i.next=null;
           Promise.resolve=()=>{throw 2};
           w.next(42).then(x=>{ok=x.done && x.value===43});
           log
        "#
            ),
            Value::Number(123.0)
        );
        assert!(!run(realm.run_next_job()).unwrap());
        eval(&realm, "d.resolve(43)");
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "ok"), Value::Boolean(false));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "ok"), Value::Boolean(true));
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A rejection closes a live iterator with its current return method.
/// Both snapshot encodings retain the job, captures and original reason.
#[test]
fn rejected_yield_after_restore() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r#"
            let log=0, reason={}, d=Promise.withResolvers(), w, i={};
            i.next=()=>({ value: d.promise });
        "#,
        );
        eval(
            &realm,
            r#"
            w.next().catch(e=>{if(e===reason) log=log*10+2});
            i.return=function(){if(this===i)log=1;throw 9};
            d.reject(reason);
        "#,
        );
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut image.input(),
        ))
        .unwrap();
        for r in [&realm, &copy] {
            assert_eq!(eval(r, "log"), Value::Number(0.0));
            assert!(run(r.run_next_job()).unwrap());
            assert_eq!(eval(r, "log"), Value::Number(1.0));
            assert!(run(r.run_next_job()).unwrap());
            assert_eq!(eval(r, "log"), Value::Number(12.0));
            assert!(!run(r.run_next_job()).unwrap());
        }
    }
}

/// Nested consumers close aliased inputs separately. Only the async return
/// result is awaited. Both codecs preserve the first error across that await.
#[test]
fn nested_close_survives_restore() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        eval(
            &realm,
            r#"
            const first={}, second={}, gate=Promise.withResolvers();
            let trace='', calls=0, caught=false;
            const inner={
                next(){ trace+='n'; return { value: 7 } },
                get return(){
                    trace+='g';
                    return function(){
                        if(this!==inner) throw 1;
                        trace+='c';
                        throw calls++===0 ? first : second;
                    };
                }
            };
            const outer={
                [Symbol.asyncIterator](){ return this },
                next(){ return { value: 7 } },
                get return(){
                    trace+='G';
                    return function(){
                        if(this!==outer) throw 2;
                        trace+='C';
                        return gate.promise;
                    };
                }
            };
            Array.fromAsync(outer, v=>Iterator.zip([inner,inner]).some(pair=>{
                trace+='s';
                return pair[0]===v && pair[1]===v;
            })).catch(e=>{ trace+='r'; caught=e===first });
        "#,
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, "trace==='nnsgcgcGC' && !caught"),
            Value::Boolean(true)
        );
        let finish = |r: &Realm<'_, Local>| {
            eval(r, "gate.reject(second)");
            assert!(run(r.run_next_job()).unwrap());
            assert!(run(r.run_next_job()).unwrap());
            assert!(!run(r.run_next_job()).unwrap());
            assert_eq!(
                eval(r, "trace==='nnsgcgcGCr' && caught"),
                Value::Boolean(true)
            );
        };
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            finish(&restored);
        }
        finish(&realm);
    }
}

/// Only rejected values of unfinished next and throw results request
/// a close. A returned result never requests a second return.
#[test]
fn close_on_rejection() {
    for (action, done, expected) in [
        ("next", false, 1.0),
        ("next", true, 0.0),
        ("throw", false, 1.0),
        ("throw", true, 0.0),
        ("return", false, 1.0),
        ("return", true, 1.0),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        wrap(
            &realm,
            r#"
            let w,i={},n=0,done,observed,d=Promise.withResolvers();
            i.next=()=>({value:d.promise,done});
            i.throw=i.next;
            i.return=()=>{n++;return i.next()};
        "#,
        );
        eval(
            &realm,
            &format!("done={done};w.{action}().catch(e=>observed=e);d.reject(31)"),
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "observed"), Value::Number(31.0));
        assert_eq!(eval(&realm, "n"), Value::Number(expected));
    }
}

/// Absent return preserves the argument without awaiting it. Absent
/// throw closes with a normal completion, then rejects with `TypeError`.
#[test]
fn missing_methods() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        "let w,i={},v=Promise.withResolvers().promise,ok=false,n=0;",
    );
    eval(&realm, "w.return(v).then(x=>{ok=x.done && x.value===v})");
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(true));
    eval(
        &realm,
        r#"
        i.return=()=>{n=1;return {}};
        w.throw(57).catch(e=>{if(e.name==='TypeError')n+=2});
    "#,
    );
    assert_eq!(eval(&realm, "n"), Value::Number(1.0));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "n"), Value::Number(3.0));
    eval(&realm, "i.return=()=>{throw 13};w.throw(57).catch(e=>n=e)");
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "n"), Value::Number(13.0));
    eval(
        &realm,
        "ok=false;i.next=()=>({});w.next().catch(e=>{ok=e.name==='TypeError'})",
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Failure to obtain a result, done or value rejects without closing.
/// The observer receives the very same thrown object.
#[test]
fn getter_errors() {
    for source in [
        "throw reason",
        "return {get done(){throw reason}}",
        "return {done:true,get value(){throw reason}}",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        wrap(
            &realm,
            &format!("let w, reason={{}}, hits=0, i={{next(){{{source}}},return(){{hits++}}}};"),
        );
        eval(&realm, "w.next().catch(e=>{if(e===reason)hits+=2})");
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "hits"), Value::Number(2.0));
    }
}

/// A synchronous failure of `PromiseResolve` closes before the caller
/// observes its promise. A throwing return getter cannot replace the reason.
#[test]
fn abrupt_promise_resolution() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        r#"
        let w, reason={}, d=Promise.withResolvers(), log=0;
        Object.defineProperty(d.promise, 'constructor', {
            get(){ log=1; throw reason; }
        });
        let i={
            next(){return {value:d.promise}},
            get return(){log=log*10+2;throw 7}
        };
    "#,
    );
    eval(&realm, "w.next().catch(e=>{if(e===reason)log=log*10+3})");
    assert_eq!(eval(&realm, "log"), Value::Number(12.0));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "log"), Value::Number(123.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Omitted arguments remain omitted. The wrapper passes at most the
/// first supplied argument, including an explicitly supplied undefined.
#[test]
fn supplied_arguments() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        r#"
        let w, count=0, getters=0;
        function f(){ if(this===i)count=count*10+arguments.length; return {}; }
        let i={
           get next(){getters++;return f},
           get throw(){getters++;return f},
           get return(){getters++;return f}
        };
    "#,
    );
    assert_eq!(
        eval(
            &realm,
            r#"
        w.next(undefined); w.next();
        w.throw(1,2); w.throw();
        w.return(2,3); w.return();
        count*10+getters
    "#
        ),
        Value::Number(1_010_105.0)
    );
    for _ in 0..6 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Guest retries during next use the explicit frame stack. Depth does
/// not grow the native stack and each result queues a separate reaction.
#[test]
fn nested_callbacks() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            wrap(
                &realm,
                "let count=0,w,i={next(){if(++count<96)w.next();return {}}};",
            );
            assert_eq!(eval(&realm, "w.next();count"), Value::Number(96.0));
            for _ in 0..96 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Async disposal calls return without arguments. It waits for the
/// result and fulfills the caller's promise with undefined.
#[test]
fn async_disposal() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(&realm, "let w,i={};");
    eval(
        &realm,
        r#"
        let log=0,d=Promise.withResolvers();
        let obj = {return(){if(arguments.length===0)log=1;return d.promise}};
        obj.dispose = w[Symbol.asyncDispose];
        obj.dispose(9).then(x=>{if(x===undefined)log+=2});
    "#,
    );
    assert_eq!(eval(&realm, "log"), Value::Number(1.0));
    assert!(!run(realm.run_next_job()).unwrap());
    eval(&realm, "d.resolve(5)");
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "log"), Value::Number(3.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Borrowed disposal returns a promise even when `GetMethod` fails.
/// Absent methods fulfill with undefined. Reactions observe invocation order.
#[test]
fn dispose_lookup_outcomes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let pending = eval(
            &realm,
            r"
            const dispose = (async function*(){})()[Symbol.asyncDispose], token = {};
            let trace = '';
            dispose.call(null).catch(e=>{trace += e instanceof TypeError ? 'n' : '?'});
            dispose.call({}).then(v=>{trace += v===undefined ? 'a' : '?'});
            dispose.call({ return: false }).catch(e=>{trace += e instanceof TypeError ? 't' : '?'});
            dispose.call({ get return(){trace += 'g'; throw token} })
                .catch(e=>{trace += e===token ? 'e' : '?'});
            trace==='g'
            ",
        );
        assert_eq!(pending, Value::Boolean(true));
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "trace==='gnate'"), Value::Boolean(true));
    }
}

/// A verified program can expose the normally hidden adapter. Borrowed
/// methods reject unrelated receivers, and a non-callable throw never closes.
#[test]
fn adapter_brand_and_invalid_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r"
            let w, trace='', i={
                next(){trace+='n'; return 7},
                get throw(){trace+='t'; return {}},
                get return(){trace+='r'; return 1}
            };
            ",
        );
        let pending = eval(
            &realm,
            r"
            let bad=0;
            for (const target of [null,i]) {
                try { w.next.call(target) } catch(e) { if(e instanceof TypeError) ++bad }
            }
            for (const name of ['next','throw','return']) {
                w[name]().catch(e=>{trace += e instanceof TypeError ? name : '?'});
            }
            bad===2 && trace==='ntr'
            ",
        );
        assert_eq!(pending, Value::Boolean(true));
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, "trace==='ntrnextthrowreturn'"),
            Value::Boolean(true)
        );
    }
}

/// Intercepted return and throw are looked up at invocation. Result
/// fields retain receiver identity and read value even on completion.
#[test]
fn intercepted_results() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r#"
            let log='', w, ok=0;
            const result=new Proxy({}, {get(t,k,r){
                if(r!==result)throw 9;
                log+=k;
                return k==='done' ? true : 17;
            }});
            const i=new Proxy({}, {get(t,k,r){
                if(r!==i)throw 8;
                log+=k;
                if(k==='throw')throw 7;
                return function(n){
                    if(this!==i || n!==3 || arguments.length!==1)throw 6;
                    return result;
                };
            }});
            Reflect.get=null;
        "#,
        );
        assert_eq!(
            eval(
                &realm,
                r#"
            function done(x){if(x.done && x.value===17)ok++;}
            w.next(3).then(done);
            w.return(3).then(done);
            w.throw().then(undefined, e=>{if(e===7)ok++;});
            ok===0 && log==='nextdonevaluereturndonevaluethrow';
        "#
            ),
            Value::Boolean(true)
        );
        for _ in 0..5 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "ok"), Value::Number(3.0));
    }
}

/// With a revoked source, invoking the adapter's cached next still
/// succeeds. Later intercepted reads reject the adapter or disposer.
#[test]
fn revoked_adapter() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r#"
            let w, count=0;
            const p=Proxy.revocable({next(){return {value:5,done:false}}}, {}), i=p.proxy;
        "#,
        );
        eval(
            &realm,
            r#"
            function reject(e){if(e instanceof TypeError)count++;}
            p.revoke();
            w.next().then(x=>{if(x.value===5)count++;});
            w.return().then(undefined,reject);
            w[Symbol.asyncDispose].call(i).then(undefined,reject);
        "#,
        );
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "count"), Value::Number(3.0));
    }
}

/// Internal reactions consume the same ready-job budget as public
/// reactions. Exhaustion bypasses guest exception handlers.
#[test]
fn ready_job_limit() {
    let code = run(compile(
        &Local,
        "try{w.next()}catch(e){1}",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1] {
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let realm = Realm::new(&Local, &policy);
            wrap(&realm, "let w,i={next(){return {value: 1}}};");
            let result = run(realm.execute(&code));
            if limit == 0 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
            } else {
                assert!(matches!(result, Ok(Value::Object(_))));
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// A yielded thenable is assimilated at a separate job boundary. Its
/// rejection closes only a live next or throw, using the current return.
#[test]
fn thenable_adoption_preserves_close_and_error_order() {
    for op in ["next", "return", "throw"] {
        for done in [false, true] {
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                wrap(
                    &realm,
                    &format!(
                        "let w,i={{}}, done={done};{}",
                        r#"
                    let trace=0, reason={};
                    const t={get then(){
                        trace=trace*10+3;
                        return function(yes,no){
                            trace=trace*10+4;
                            no(reason);yes(null);throw 9;
                        };
                    }};
                    function f(){return {
                        get done(){trace=trace*10+1;return done},
                        get value(){trace=trace*10+2;return t}
                    };}
                    i.next=f; i.return=f; i.throw=f;
                "#
                    ),
                );
                let input = format!(
                    "const p=w.{op}();{}",
                    r#"
                    Object.defineProperty(i,'return',{get(){
                        trace=trace*10+5;
                        return function(){if(this===i)trace=trace*10+6;throw 7};
                    }});
                    p.then(()=>{trace=0},err=>{if(err===reason)trace=trace*10+8});
                    trace;
                "#
                );
                assert_eq!(eval(&realm, &input), Value::Number(123.0));
                let closed = op != "return" && !done;
                let at_close = if closed { 123_456.0 } else { 1234.0 };
                for value in [1234.0, at_close, 10.0 * at_close + 8.0] {
                    assert!(run(realm.run_next_job()).unwrap());
                    assert_eq!(eval(&realm, "trace"), Value::Number(value));
                }
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// Internal reactions ignore a guest promise's then override. A getter
/// on the original promise must remain untouched even after disposal.
#[test]
fn disposal_and_yield_ignore_guest_then() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        r#"
        let w, d=Promise.withResolvers(), trace=0;
        let i={ next(){return {value:d.promise}} };
        Object.defineProperty(d.promise,"then",{ get(){throw 9} });
    "#,
    );
    eval(
        &realm,
        r#"
        const obj={return(){return d.promise}};
        obj.finish=w[Symbol.asyncDispose];
        obj.finish().then(n=>{if(n===undefined)trace=trace*10+1});
        w.next().then(x=>{trace=trace*10+x.value});
        d.resolve(2);
    "#,
    );
    for trace in [0.0, 0.0, 1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "trace"), Value::Number(trace));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Missing throw closes synchronously. Neither the completion nor the
/// then property of the returned object participates in the rejection.
#[test]
fn missing_throw_does_not_unwrap_close_result() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        r"
        let w, log=0;
        let i={
            get throw(){log=1;return null;},
            get return(){log=log*10+2;return function(){
                if(this===i && arguments.length===0) log=log*10+3;
                return {get then(){log=log*10+4;throw 9;}};
            };}
        };
    ",
    );
    eval(
        &realm,
        "w.throw(17).catch(e=>{if(e.name==='TypeError')log=log*10+5;});",
    );
    assert_eq!(eval(&realm, "log"), Value::Number(123.0));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "log"), Value::Number(1235.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A throwing thenable getter rejects the wrapper asynchronously. A
/// replacement close method is observed, and its error cannot take priority.
#[test]
fn throwing_thenable_getter_defers_close_until_rejection_job() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            r"
            let w, log=0, reason={}, v={get then(){log=1;throw reason;}};
            let i={ next(){return {value:v};},return(){log=7;} };
        ",
        );
        eval(
            &realm,
            r"
            w.next().catch(e=>{if(e===reason)log=log*10+3;});
            i.return=function(){if(this===i)log=log*10+2;throw 4;};
        ",
        );
        assert_eq!(eval(&realm, "log"), Value::Number(1.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "log"), Value::Number(12.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "log"), Value::Number(123.0));
        assert!(!run(realm.run_next_job()).unwrap());
    }
}
