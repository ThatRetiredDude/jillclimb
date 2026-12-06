//! Observe async iterator operations through the public VM and job queue.
#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Builder, Constant, Instruction, Layout, Register, Text};
use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource, Value, compile,
};
use policy::Budget;
use snapshot_examples::{Encoding, Output};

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
