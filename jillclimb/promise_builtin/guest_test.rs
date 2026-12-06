//! Promise behavior observed through the public interpreter API.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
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

/// Try passes arbitrarily many arguments in order, calls synchronously,
/// and preserves the identity of a returned promise of the same constructor.
#[test]
fn try_identity_and_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        const deferred = Promise.withResolvers();
        let seen = 0;
        const same = Promise.try((a,b,c,d,e,f) => {
            seen = a*1e5 + b*1e4 + c*1e3 + d*1e2 + e*10 + f;
            return deferred.promise;
        }, 1,2,3,4,5,6);
        same === deferred.promise && seen === 123456;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The embedder may call a retained resolver after compilation and
/// evaluation. A throwing reaction propagates identity to a later job.
#[test]
fn retained_resolver_and_throwing_reaction() {
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(resolve) = eval(
        &realm,
        r#"
        const d = Promise.withResolvers();
        const item = {};
        let ok = false;
        d.promise.then(x => { throw x; }).catch(e => {ok = (e === item);});
        d.resolve;
    "#,
    ) else {
        panic!("missing resolver")
    };
    assert!(!run(realm.run_next_job()).unwrap());
    let item = eval(&realm, "item");
    assert_eq!(
        run(realm.call(resolve, Value::Null, &[item])).unwrap(),
        Value::Undefined
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(false));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Settling two dormant reactions requires two available job slots at
/// once. Guest code cannot catch exhaustion or resume a retired realm.
#[test]
fn settlement_enforces_the_ready_quota() {
    let program = run(compile(
        &Local,
        r#"
        const d=Promise.withResolvers();
        d.promise.then();
        d.promise.then();
        try { d.resolve(9); } catch (e) { throw 1; }
    "#,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for n in [0, 1, 2] {
            policy.set(Resource::Jobs, Limit::Finite(n));
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&program));
            if n < 2 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            } else {
                result.unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// Repeated adoption makes progress one job at a time with a constant
/// guest-frame quota and a 128 KiB native stack.
#[test]
fn thenable_chain_fits_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::default();
            policy.set(Resource::Frames, Limit::Finite(8));
            policy.set(Resource::Jobs, Limit::Finite(1));
            let realm = Realm::new(&Local, &policy);
            eval(
                &realm,
                r#"
            let left=256;
            let finalValue=0;
            const t={then:function(yes,no){
                left=left-1;
                if (left===0) yes(17);
                else yes(t);
                no(0);
            }};
            Promise.resolve(t).then(n=>{finalValue=n;});
        "#,
            );
            for _ in 0..257 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(eval(&realm, "finalValue"), Value::Number(17.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Generic Promise methods construct with a fresh executor and then
/// call the captured function, ignoring its own return value.
#[test]
fn custom_promise_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let seen=0;
        function yes(n) { seen=seen*10+n; return false; }
        function no(n) { seen=seen*10-n; return false; }
        function C(executor) {
            if (new.target !== C || executor.length !== 2 || executor.name !== "") throw 1;
            executor();
            executor(yes, no);
            this.value=seen;
        }
        C.resolve=Promise.resolve;
        C.reject=Promise.reject;
        C.withResolvers=Promise.withResolvers;
        const a=C.resolve(4);
        const b=C.reject(1);
        const d=C.withResolvers();
        a.value===0 && b.value===4 && d.promise.value===39 &&
            d.resolve===yes && d.reject===no;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An invalid pair is recorded without throwing. A second initialization
/// throws immediately, and the constructor's own throw takes precedence.
#[test]
fn capability_executor_reentry_and_throw_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let seen=0;
        function C(executor) {
            executor(undefined, 1);
            seen=1;
            try { executor(); } catch(e) { seen=2; }
            throw 9;
        }
        C.withResolvers=Promise.withResolvers;
        try { C.withResolvers(); } catch(e) { seen=seen*10+e; }
        seen;
    "#,
    );
    assert_eq!(result, Value::Number(29.0));
    let result = eval(
        &realm,
        r#"
        let saved;
        function D(e) { saved=e; e(null,null); seen=3; }
        D.reject=Promise.reject;
        try {D.reject();} catch(e) {seen=seen*10+1;}
        try {saved();} catch(e) {seen=seen*10+2;}
        seen;
    "#,
    );
    assert_eq!(result, Value::Number(312.0));
}

/// Then selects the guest species constructor and defers settlement of
/// its result capability until the reaction job runs.
#[test]
fn then_calls_custom_species() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let seen=0;
        function C(e) {
            this.tag=7;
            e(n => {seen=n}, n => {seen=-n});
        }
        const p=Promise.resolve(18);
        const ctor={};
        ctor[Symbol.species]=C;
        p.constructor=ctor;
        const child=p.then(n => {throw n;});
        child.tag===7 && seen===0;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "seen"), Value::Number(-18.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Successful cleanup preserves the original result and object identity.
/// Throwing cleanup or a rejected cleanup promise overrides that result.
#[test]
fn finally_preserves_or_overrides_the_original() {
    for (method, callback, expected) in [
        ("resolve", "return 4;", 11),
        ("reject", "return Promise.resolve(9);", 12),
        ("resolve", "return Promise.reject(other);", 13),
        ("reject", "throw other;", 13),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let src = format!(
            r#"
            let seen=0;
            let original={{}}, other={{}};
            Promise.{method}(original)
                .finally(() => {{seen=10; {callback}}})
                .then(n => {{if (n===original) seen+=1;}},
                      e => {{if (e===original) seen+=2; if (e===other) seen+=3;}});
            seen;
        "#
        );
        assert_eq!(eval(&realm, &src), Value::Number(0.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "seen"), Value::Number(10.0));
        for _ in 0..8 {
            if !run(realm.run_next_job()).unwrap() {
                break;
            }
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "seen"), Value::Number(f64::from(expected)));
    }
}

/// Generic finally looks up then dynamically. A callable receives no
/// arguments and the completion thunk has an empty name and arity zero.
#[test]
fn finally_on_a_guest_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        const obj={};
        obj.cleanup=Promise.prototype.finally;
        const item={};
        obj.then=function(f,r) { return this===obj && f===item && r===item; };
        const plain=obj.cleanup(item);
        const done=Promise.resolve(0);
        Promise.resolve=null;
        done.then=function(thunk, missing) {
            if (thunk.name !== "" || thunk.length !== 0 || missing !== undefined) throw 1;
            try {thunk(7);} catch(e) {return e===item;}
            return false;
        };
        obj.then=function(f,r) {
            if (this!==obj || f===r || f.length!==1 || r.name!=="") throw 2;
            return r(item);
        };
        const ok=obj.cleanup(function(...args) {
            if (args.length!==0) throw 3;
            return done;
        });
        plain && ok;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Finally captures a constructor from verified code and invokes the
/// internal `PromiseResolve` even when that constructor has no resolve method.
#[test]
fn finally_uses_the_guest_species() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let trace=0;
        function C(executor) {
            trace=trace*10+3;
            executor(n=>{trace=trace*10+n}, e=>{throw e});
            this.then=fn=>fn();
        }
        const obj={constructor:{}};
        obj.constructor[Symbol.species]=C;
        obj.cleanup=Promise.prototype.finally;
        obj.then=f=>{trace=1; return f(7)};
        const result=obj.cleanup(()=>{trace=trace*10+2; return 4});
        trace===1234 && result===7;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An arrow species causes a `TypeError` before accessing then, including
/// when the cleanup argument is non-callable.
#[test]
fn arrow_species_is_not_a_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let seen=0;
        const obj={constructor:{}};
        obj.constructor[Symbol.species]=()=>{seen=4};
        obj.cleanup=Promise.prototype.finally;
        obj.then=()=>{seen=8};
        try { obj.cleanup(1); } catch(e) { seen=seen+1; }
        seen;
    "#,
    );
    assert_eq!(result, Value::Number(1.0));
}

/// Only the first input to settle wins. An empty race remains pending
/// even while a separate race completes with a rejection.
#[test]
fn race_waits_for_the_first_settlement() {
    let realm = Realm::new(&Local, &Policy::default());
    let initial = eval(
        &realm,
        r#"
        let seen=0;
        Promise.race([]).then(()=>{seen=8},()=>{seen=9});
        const first=Promise.withResolvers();
        const second=Promise.withResolvers();
        Promise.race([first.promise, second.promise]).then(n=>{seen=n}, e=>{seen=-e});
        second.reject(3);
        first.resolve(4);
        seen;
    "#,
    );
    assert_eq!(initial, Value::Number(0.0));
    for _ in 0..3 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "seen"), Value::Number(-3.0));
}

/// Race caches the constructor's resolve method. A consumer throw
/// closes the iterator, preserving the original reason over a close throw.
#[test]
fn race_closes_only_on_a_consumer_error() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let trace=0;
        function C(e) { this.tag=1; e(n=>{trace=trace*10+n},e=>{trace=trace*10+e}); }
        C.race=Promise.race;
        C.resolve=function(n) {
            if (this!==C) throw 1;
            C.resolve=null;
            return {then:function(yes) {
                if (n===2) throw 5;
                yes(3);
            }};
        };
        const iterable={};
        iterable[Symbol.iterator]=function(){
            let next=0;
            return {
                next:()=>{next+=1;return {value:next};},
                return:()=>{trace=trace*10+4;throw 6;}
            };
        };
        const result=C.race(iterable);
        trace===345 && result.tag===1;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert_eq!(
        eval(
            &realm,
            r#"
        trace=0; C.resolve=n=>n;
        iterable[Symbol.iterator]=()=>({
            next:()=>{throw 2;}, return:()=>{trace=3;}
        });
        C.race(iterable);
        trace;
    "#
        ),
        Value::Number(2.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}
