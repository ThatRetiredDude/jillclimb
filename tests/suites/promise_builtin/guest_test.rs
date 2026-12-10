//! Promise behavior observed through the public interpreter API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

use jillclimb_snapshot_examples::{Encoding, Output};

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

/// The species getter returns its receiver unchanged. A primitive species
/// must stop chaining before a reaction is registered.
#[test]
fn primitive_species_stops_chaining() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        const get = Object.getOwnPropertyDescriptor(Promise, Symbol.species).get;
        const p = Promise.resolve(3);
        let reads = 0;
        p.constructor = { get [Symbol.species]() { reads++; return 3; } };
        let blocked = false;
        try { p.then(() => { throw 1; }); }
        catch (e) { blocked = e instanceof TypeError; }
        blocked && reads === 1 && get.call(null) === null && Object.is(get.call(-0), -0);
    "#,
        ),
        Value::Boolean(true),
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A revoked thenable rejects on lookup without queuing an adoption job.
/// A later call to either resolver cannot replace that rejection.
#[test]
fn revoked_thenable_consumes_the_resolving_pair() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            r#"
        const revoked = Proxy.revocable({}, {});
        revoked.revoke();
        let seen = 0;
        const d = Promise.withResolvers();
        d.promise.then(() => { seen = -1; }, e => { seen = e instanceof TypeError ? 1 : -2; });
        d.resolve(revoked.proxy);
        d.reject(42);
        d.resolve(0);
        seen;
    "#,
        ),
        Value::Number(0.0),
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "seen"), Value::Number(1.0));
    assert!(!run(realm.run_next_job()).unwrap());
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

/// A suspended chain that constructs and iterates a new Promise consumes
/// its original budget. Guest catch cannot turn exhaustion into completion.
#[test]
fn restored_combinator_job_respects_the_exact_remaining_fuel() {
    use std::pin::pin;

    let setup = run(compile(
        &Local,
        "let seen=0; Promise.resolve().then(() => {
            try {
                Promise.all([8]).then(values => { seen += values[0] });
                seen=1;
            } catch(e) { seen=-1 }
        }); seen",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(pin!(realm.execute(&setup))).unwrap(),
                Value::Number(0.0)
            );
            let mut before = Output::new(codec);
            let cut = realm.snapshot(&mut before).unwrap();
            let start = cut.budget().used(Resource::Fuel);
            assert!(run(pin!(realm.run_next_job())).unwrap());
            let mut after = Output::new(codec);
            let boundary = realm
                .snapshot(&mut after)
                .unwrap()
                .budget()
                .used(Resource::Fuel);
            assert!(boundary > start + 1);
            for _ in 0..2 {
                assert!(run(pin!(realm.run_next_job())).unwrap());
            }
            assert!(!run(pin!(realm.run_next_job())).unwrap());
            assert_eq!(eval(&realm, "seen"), Value::Number(9.0));
            for ceiling in [
                start,
                start + (boundary - start) / 2,
                boundary - 1,
                boundary,
                boundary + 1,
            ] {
                let mut stricter = policy.clone();
                stricter.set(Resource::Fuel, Limit::Finite(ceiling));
                let restored = run(pin!(Realm::restore(
                    &Local,
                    &stricter,
                    &cut,
                    &mut before.input()
                )))
                .unwrap();
                if ceiling >= boundary {
                    assert!(run(pin!(restored.run_next_job())).unwrap());
                    let mut actual = Output::new(codec);
                    let state = restored.snapshot(&mut actual).unwrap();
                    assert_eq!(actual.bytes(), after.bytes());
                    assert_eq!(state.budget().used(Resource::Fuel), boundary);
                }
                assert!(jillclimb_host::poll(pin!(restored.run_next_job())).is_pending());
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

/// Failure to invoke a thenable closes the iterator. A close failure
/// preserves the original reason, but a throwing reject escapes the call.
#[test]
fn combinator_close_and_reject_precedence() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        (() => {
            const original = {}, closeError = {}, rejectError = {};
            const throwing = {get then() { throw original; }};
            let checked = 0;
            for (const combine of [Promise.all, Promise.allSettled, Promise.any, Promise.race]) {
                for (const input of [null, {then: 0}, throwing]) {
                    let trace = "", reason;
                    function C(executor) {
                        executor(() => { trace += "fulfilled"; }, error => {
                            trace += "reject";
                            reason = error;
                            throw rejectError;
                        });
                    }
                    C.resolve = element => element;
                    const source = {
                        [Symbol.iterator]() { return this; },
                        next() {
                            if (trace) return {done: true};
                            trace += "next ";
                            return {value: input};
                        },
                        get return() {
                            trace += "close ";
                            throw closeError;
                        }
                    };
                    try { combine.call(C, source); return false; }
                    catch (e) { if (e !== rejectError) return false; }
                    if (trace !== "next close reject") return false;
                    if (input === throwing ? reason !== original : !(reason instanceof TypeError))
                        return false;
                    checked++;
                }
            }
            return checked === 12;
        })()
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Revocation by the capability constructor makes the next resolve
/// lookup fail before touching the iterable. No work may escape as a job.
#[test]
fn revoked_combinator_rejects_before_open() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        (() => {
            const promise = {};
            let trace = "";
            const source = {get [Symbol.iterator]() { trace += "iterator "; }};
            const ctor = Proxy.revocable(function(executor) {
                trace += "construct ";
                executor(() => { trace += "resolve "; }, error => {
                    trace += error instanceof TypeError ? "reject" : "wrong";
                });
                ctor.revoke();
                return promise;
            }, {});
            ctor.proxy.resolve = value => value;
            return Promise.all.call(ctor.proxy, source) === promise &&
                trace === "construct reject";
        })()
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Ordered combinators preserve the input order and object identities,
/// even when the second deferred input settles first.
#[test]
fn ordered_combinators_capture_each_outcome() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        r#"
        const a=Promise.withResolvers(), b=Promise.withResolvers();
        const x={}, y={};
        let all, any, states, errors;
        Promise.all([a.promise,x]).then(xs=>{all=xs});
        Promise.any([a.promise,b.promise]).then(v=>{any=v});
        Promise.allSettled([a.promise,b.promise]).then(xs=>{states=xs});
        Promise.any([b.promise,Promise.reject(x)]).catch(e=>{errors=e});
        b.reject(y);
        a.resolve(y);
    "#,
    );
    for _ in 0..12 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(
            &realm,
            r#"
        Array.isArray(all) && all.length===2 && all[0]===y && all[1]===x &&
        any===y && Array.isArray(states) && states.length===2 &&
        states[0].status==="fulfilled" && states[0].value===y &&
        states[1].status==="rejected" && states[1].reason===y &&
        Object.getPrototypeOf(errors)===AggregateError.prototype &&
        Array.isArray(errors.errors) && errors.errors.length===2 &&
        errors.errors[0]===y && errors.errors[1]===x;
    "#
        ),
        Value::Boolean(true)
    );
}

/// Synchronous invocations cannot complete the aggregate until the
/// iterator finishes. Paired settlement callbacks share their one-shot bit.
#[test]
fn synchronous_then_cannot_finalize_early() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let calls=0, values, old;
        function C(e) { e(v=>{calls++;values=v},e=>{throw e}); }
        C.allSettled=Promise.allSettled;
        C.resolve=function(n) {
            return {then:function(yes,no) {
                if (yes.length!==1 || no.length!==1 || yes.name!=="" || no.name!=="") throw 1;
                if (n===1) {old=yes; no(4); yes(n);}
                else {yes(5); no(n);}
                if (calls!==0) throw 2;
            }};
        };
        C.allSettled([1,2]);
        old(7);
        calls===1 && values.length===2 && values[0].reason===4 && values[1].value===5;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Empty arrays complete without jobs. A throwing result callback
/// is routed through the result capability's rejection function.
#[test]
fn empty_combinators_and_throwing_capabilities() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let trace=0;
        function C(e) {
            e(xs=>{trace=trace*10+xs.length+1;throw 2},n=>{
                if (n===2 || n===3) { trace=10*trace+n; return; }
                const desc=Object.getOwnPropertyDescriptor(n,"errors");
                if (desc.value.length===0 && !desc.enumerable && desc.writable && desc.configurable) throw 3;
            });
        }
        C.resolve=Promise.resolve;
        C.all=Promise.all;
        C.any=Promise.any;
        C.allSettled=Promise.allSettled;
        C.all([]); C.allSettled([]); C.any([]);
        trace;
    "#,
    );
    assert_eq!(result, Value::Number(12123.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Calling the final element outside iteration forwards the capability's
/// completion. Re-entering a consumed callback cannot deliver twice.
#[test]
fn escaped_element_forwards_result_once() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        let saved, count=0, rejected=0;
        function C(e) {
            e(xs=>{count++; if (saved(2)!==undefined) throw 7; return xs[0];},
              n=>{rejected=n});
        }
        C.resolve=()=>({then:yes=>{saved=yes}});
        C.all=Promise.all;
        C.all([0]);
        const answer=saved(9);
        const again=saved(8);
        answer===9 && again===undefined && count===1 && rejected===0;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert_eq!(
        eval(
            &realm,
            r#"
        C.resolve=()=>({then:yes=>{saved=yes;throw 3}});
        C.all([0]);
        saved(7);
        count===1 && rejected===3;
    "#
        ),
        Value::Boolean(true)
    );
}

/// The final `any` rejection and either final `allSettled` callback
/// return the result of calling the capability, including its object identity.
#[test]
fn escaped_settlement_returns_the_capability_result() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        r#"
        let yes, no;
        const resolved = {}, rejected = {};
        function C(executor) { executor(() => resolved, () => rejected); }
        C.resolve = () => ({then(a,b){ yes=a; no=b; }});
        Promise.any.call(C,[0]);
        const a = no(1);
        Promise.allSettled.call(C,[0]);
        const b = yes(2);
        Promise.allSettled.call(C,[0]);
        const c = no(3);
        a === rejected && b === resolved && c === resolved && yes(4) === undefined;
    "#,
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Both encodings preserve partially filled collections, queued cleanup
/// thunks, shared values and the exact work spent by the remaining jobs.
#[test]
fn restore_partial_aggregates_and_cleanup() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for jobs in [1, 3] {
            let original = Realm::new(&Local, &policy);
            eval(
                &original,
                r#"
                let trace=0, values;
                const x={}, a=Promise.withResolvers(), b=Promise.withResolvers();
                Promise.allSettled([a.promise,b.promise]).finally(()=>{
                    trace=1;
                    return 9;
                }).then(xs=>{values=xs;trace=10*trace+2});
                b.reject(x);
                a.resolve(x);
            "#,
            );
            for _ in 0..jobs {
                assert!(run(original.run_next_job()).unwrap());
            }
            let mut out = Output::new(encoding);
            let checkpoint = original.snapshot(&mut out).unwrap();
            let mut stricter = Policy::permissive();
            stricter.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &stricter,
                    &checkpoint,
                    &mut out.input()
                )),
                Err(jillclimb_interpreter::SnapshotError::Fault(
                    Fault::Exhausted(Resource::Jobs)
                ))
            ));
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for realm in [&original, &restored] {
                for _ in jobs..7 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(
                    eval(
                        realm,
                        "trace===12 && values[0].value===x && values[1].reason===x"
                    ),
                    Value::Boolean(true)
                );
            }
            let mut before = Output::new(encoding);
            let mut after = Output::new(encoding);
            let a = original.snapshot(&mut before).unwrap();
            let b = restored.snapshot(&mut after).unwrap();
            assert_eq!(before.bytes(), after.bytes());
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}

/// A rejected callback for an already fulfilled element must not
/// account for a different, still-pending element after a checkpoint.
#[test]
fn opposite_callback_never_completes_a_pending_element() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        eval(
            &original,
            r#"
            let yes,no,last,calls=0,result;
            function C(e) { e(xs=>{calls++;result=xs},()=>{}); }
            C.allSettled=Promise.allSettled;
            C.resolve=n=>({then(a,b){if(n===0){yes=a;no=b;}else{last=b;}}});
            C.allSettled([0,1]);
            yes(1);
        "#,
        );
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(eval(realm, "no(2); calls;"), Value::Number(0.0));
            assert_eq!(
                eval(
                    realm,
                    r#"
                last(3); no(4);
                calls===1 && result[0].value===1 && result[1].reason===3;
            "#
                ),
                Value::Boolean(true)
            );
            assert!(!run(realm.run_next_job()).unwrap());
        }
    }
}

/// A borrowed catch and a combinator's Invoke both send the primitive
/// receiver to the inherited getter and to the resulting then function.
#[test]
fn primitive_then_keeps_its_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        r#"
        let trace=0;
        Object.defineProperty(Number.prototype,"then",{get:function(){
            "use strict";
            if (typeof this!=="number") throw 1;
            trace=trace*10+this;
            return function(yes,no) {
                "use strict";
                if(this===2 && yes===undefined && no===7)return this;
                if(this===3){yes(4);return;}
                throw 1;
            };
        }});
        const n=Promise.prototype.catch.call(2,7);
        function C(e){e(x=>{trace=trace*10+x[0]},e=>{throw e})}
        C.resolve=x=>x;
        C.all=Promise.all;
        C.all([3]);
        n===2 && trace===234;
    "#,
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The prototype getter can revoke the new target. Only a non-object
/// result requires `GetFunctionRealm`, and an invalid executor reads nothing.
#[test]
fn derived_constructor_checks_realm_only_for_fallback() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        r#"
        let reads=0, calls=0;
        function target(value){
            const pair=Proxy.revocable(function(){}, {
                get(t,k,r){
                    if(r!==pair.proxy || k!=="prototype") throw 9;
                    reads++;
                    pair.revoke();
                    return value;
                }
            });
            return pair.proxy;
        }
        const exec=()=>{calls++};
        const primitive=target(0);
        let failures=0;
        try { Reflect.construct(Promise,[123],primitive) }
        catch(e){ if(e instanceof TypeError && reads===0) failures++; }
        try { Reflect.construct(Promise,[exec],primitive) }
        catch(e){ if(e instanceof TypeError && reads===1 && calls===0) failures++; }
        const proto={};
        const p=Reflect.construct(Promise,[exec],target(proto));
        failures===2 && reads===2 && calls===1 && Object.getPrototypeOf(p)===proto;
    "#,
    );
    assert_eq!(seen, Value::Boolean(true));
}

/// An inherited then trap cannot re-settle the claimed resolver. The
/// reactions it attaches join the original FIFO even on abrupt completion.
#[test]
fn inherited_proxy_getter_can_attach_but_cannot_resettle() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        r#"
        const d=Promise.withResolvers(), reason={};
        let trace=0;
        function watch(n){d.promise.catch(x=>{if(x===reason) trace=trace*10+n})}
        watch(1);
        const proxy=new Proxy({}, {get(t,k,r){
            if(k!=="then" || r!==receiver) throw 8;
            d.resolve(77); d.reject(88); watch(2);
            throw reason;
        }});
        const receiver=Object.create(proxy);
        Reflect.get=null;
        d.resolve(receiver);
        watch(3);
        trace;
    "#,
    );
    assert_eq!(seen, Value::Number(0.0));
    for expected in [1.0, 12.0, 123.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "trace"), Value::Number(expected));
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Species selection, custom capability construction and `GetPromiseResolve`
/// visit the constructor proxy in the specified order with its own receiver.
#[test]
fn proxy_species_and_aggregate_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        r#"
        let trace=0, values;
        const token={};
        const ctor=new Proxy(function(){}, {
            get(t,k,r){
                if(r!==ctor) throw 1;
                if(k===Symbol.species){trace=trace*10+1;return ctor}
                if(k==="resolve"){
                    trace=trace*10+3;
                    return function(n){
                        if(this!==ctor) throw 2;
                        return {then(ok){ok(n)}};
                    };
                }
                throw 3;
            },
            construct(t,args,c){
                if(c!==ctor) throw 4;
                trace=trace*10+2;
                args[0](v=>{values=v},e=>{throw e});
                return token;
            }
        });
        const p=Promise.resolve(5);
        p.constructor=ctor;
        const a=p.then(n=>n+1);
        const b=Promise.all.call(ctor,[8,9]);
        a===token && b===token && trace===1223 && values[0]===8 && values[1]===9;
    "#,
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "values"), Value::Number(6.0));
    assert!(!run(realm.run_next_job()).unwrap());
}
