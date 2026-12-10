//! Evaluate retained functions and jobs through the embedding interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb_host::{Deadline, JsonScratch, Local, conformance_policy, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, ExecutionError, Fault, JsonModule, JsonModuleError, Limit,
    Policy, Realm, Resource, TextModule, Value, compile,
};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    run(realm.execute(&program)).unwrap_or_else(|error| panic!("cannot execute {source}: {error}"))
}

/// Captures and code outlive both the host's program and its source. Later
/// scripts can call the same function and see its updated private bindings.
#[test]
fn retained_closures() {
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(inc) = eval(
        &realm,
        "function make(s){ return (n) => s+=n; } let inc=make(2); inc;",
    ) else {
        panic!("expected function")
    };
    assert_eq!(
        run(realm.call(inc, Value::Undefined, &[Value::Number(3.0)])).unwrap(),
        Value::Number(5.0)
    );
    assert_eq!(eval(&realm, "inc(4)"), Value::Number(9.0));
    assert_eq!(
        eval(
            &realm,
            "function both(f){ return f(10) + f(20); } both(inc)"
        ),
        Value::Number(58.0)
    );
}

/// Constructor calls, rest parameters, and method receivers use the new
/// frame's bindings. A primitive return preserves the constructed receiver.
#[test]
fn receivers_and_constructors() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        function C(x,...xs) {
            if (new.target !== C) throw 1;
            this.get = () => this.n;
            this.n = x + xs[0] + xs.length;
            return 44;
        }
        const c=new C(3,4);
        c.get();
    "#
        ),
        Value::Number(8.0)
    );
}

/// An exception can cross functions in different programs. Handlers retain
/// the position of the pending call and execute finally blocks in order.
#[test]
fn cross_program_unwind() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        "let trace=0;function f(){try{throw 6;}finally{trace=1;}}",
    );
    assert_eq!(
        eval(
            &realm,
            "function g(){f()}try{g()}catch(x){trace=trace*10+x} trace;"
        ),
        Value::Number(16.0)
    );
}

/// Exceeding a frame quota bypasses all guest catches. A suspended caller's
/// lexical state cannot leak out of a realm retired by a terminal fault.
#[test]
fn guest_frame_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(4));
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        "function recur(){try{return recur()}catch(e){return 7}}recur();",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// Promise executors run synchronously. Jobs wait for explicit host
/// scheduling, share closures across evaluations, and run in FIFO order.
#[test]
fn promise_jobs() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        let log=0;
        const p=new Promise(resolve => { log=1; resolve(2); });
        p.then(n => {log=log*10+n;return 4;}).then(n => { log=log*10+n; });
        p.then(() => { log=log*10+3; });
        log;
    "#
        ),
        Value::Number(1.0)
    );
    for n in [12.0, 123.0, 1234.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "log;"), Value::Number(n));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Rejected promises and thenable adoption preserve guest exception
/// identity and ignore subsequent attempts to settle the same promise.
#[test]
fn promise_rejection() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        r#"
        let result;
        const reason={};
        const thenable={then:function(yes,no){no(reason);yes(1);}};
        Promise.resolve(thenable).then(null, e=> {result=(e===reason);});
    "#,
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "result;"), Value::Boolean(true));
}

/// Native forwarding can enter another native function and resume a guest
/// without losing the receiver or reading beyond the argument window.
#[test]
fn forwarded_call() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        function read(x, y) { 'use strict'; return this.base+x+y; }
        const object={base:6};
        const has = Object.prototype.hasOwnProperty;
        if (!has.call(object,'base')) throw 1;
        read.call.call(read,object,10,18);
    "#
        ),
        Value::Number(34.0)
    );
}

/// A guest throw through a native array callback keeps its identity.
/// Mutations and early exits occur in index order, including nested calls.
#[test]
fn native_callbacks() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        let order = 0;
        let sentinel = {};
        const values = [1,2,3];
        if (!values.some(v=> {order=order*10+v;return v===2;})) throw 1;
        try {
            values.every(v => [3].some(w => {order = order*10+w;throw sentinel;}));
            throw 2;
        } catch(x) {if(x!==sentinel)throw 3;}
        order;
    "#
        ),
        Value::Number(123.0)
    );
}

/// A copied deadline cannot renew time or disguise cancelled dependency
/// compilation as a syntax error. A fresh request starts independently.
#[test]
fn compiler_deadlines() {
    let policy = conformance_policy();
    let original = Deadline::new(Duration::ZERO);
    let child = original;
    assert!(original.expired());
    assert_eq!(child.remaining(), Duration::ZERO);
    let options = CompileOptions::default();
    assert!(matches!(
        run(compile(&child, "function", options, &policy)),
        Err(CompileError::Fault(Fault::Cancelled))
    ));
    assert!(matches!(
        run(TextModule::new("value").compile(&child, &policy)),
        Err(Fault::Cancelled)
    ));
    assert!(matches!(
        run(JsonModule::new("{").compile(&child, &JsonScratch, &policy)),
        Err(JsonModuleError::Fault(Fault::Cancelled))
    ));

    let fresh = Deadline::default();
    assert!(fresh.remaining() <= Deadline::TIMEOUT);
    assert!(matches!(
        run(compile(&fresh, "function", options, &policy)),
        Err(CompileError::Syntax { .. })
    ));
    let code = run(compile(&fresh, "6 * 7", options, &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(42.0));
}
