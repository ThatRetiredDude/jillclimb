//! Intercepted Temporal fields, options and constructor prototypes.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile,
};
use jillclimb_temporal_test::check;

/// A proxy can supply absent keys from an inherited trap. Get preserves
/// the bag receiver and completes coercion before the next property.
#[test]
fn inherited_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        let log='';
        const base=new Proxy({year:2024,month:2,day:29},{
            get(t,k,r){
                if (r!==bag) throw 1;
                log+=k+' ';
                if(k==='month') return {valueOf(){log+='number ';return t[k]}};
                return t[k];
            }
        });
        const bag=Object.create(base);
        const opts=new Proxy({}, {get(t,k){log+=k;return 'reject'}});
        Temporal.PlainDate.from(bag,opts).day===29 &&
        log==='calendar day month number monthCode year overflow'",
    );
    check(&realm,"
        log='';
        const delta=new Proxy({ days: 1 },{get(t,k){log+=k+' ';return t[k]}});
        Temporal.Duration.from(delta).days===1 &&
        log==='days hours microseconds milliseconds minutes months nanoseconds seconds weeks years '");
}

/// Proxy invariant failures and revocation interrupt the field sequence.
/// A proxy around a Temporal object does not inherit its private slots.
#[test]
fn abrupt_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "let count=0; const t={}; Object.defineProperty(t,'hour',{value:1,writable:false,configurable:false}); const p=new Proxy(t,{get(){count++;return 2}}); try{Temporal.PlainTime.from(p);false}catch(e){count===1 && e instanceof TypeError}",
        "const rev=Proxy.revocable({}, {get(){rev.revoke();return 1}}); try{Temporal.PlainTime.from(rev.proxy);false}catch(e){e instanceof TypeError}",
        "const d=new Temporal.PlainDate(2024,1,2); try{Temporal.PlainDate.from(new Proxy(d,{}));false}catch(e){e instanceof TypeError}",
        "try{d.toString(new Proxy({},{get(){throw d}}));false}catch(e){e===d}",
    ] {
        check(&realm, script);
    }
}

/// Derived prototype lookup occurs only after argument validation.
/// A fallback through a newly revoked proxy must throw.
#[test]
fn constructor_prototypes() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "function F(){} const proto={}; let reads=0; const target=new Proxy(F,{get(f,k){if(k==='prototype'){reads++;return proto}return f[k]}}); const d=Reflect.construct(Temporal.PlainDate,[2024,2,29],target); reads===1 && Object.getPrototypeOf(d)===proto && Temporal.PlainDate.from(d).day===29",
        "try{Reflect.construct(Temporal.PlainDate,[2023,2,29],target);false}catch(e){reads===1 && e instanceof RangeError}",
        "const t=Reflect.construct(Temporal.Duration,[1,2,3],target); reads===2 && Object.getPrototypeOf(t)===proto && Temporal.Duration.from(t).weeks===3",
        "const rev=Proxy.revocable(F,{get(){rev.revoke();return null}}); try{Reflect.construct(Temporal.PlainTime,[],rev.proxy);false}catch(e){e instanceof TypeError}",
        "const obj=Proxy.revocable(F,{get(){obj.revoke();return proto}}); Object.getPrototypeOf(Reflect.construct(Temporal.PlainTime,[],obj.proxy))===proto",
    ] {
        check(&realm, script);
    }
}

/// Conversion hooks are also intercepted. Each sees the original
/// receiver and the hint for its particular field.
#[test]
fn proxied_conversion() {
    check(
        &Realm::new(&Local, &Policy::default()),
        "
        let log='';
        const p=new Proxy({}, {get(t,k,r){
            if(k!==Symbol.toPrimitive)throw 1;
            return function(hint){
                if(this!==r)throw 2;
                log+=hint;
                return hint==='number'?29:'M02';
            };
        }});
        const d=Temporal.PlainDate.from({year:2024,monthCode:p,day:p});
        d.day===29 && d.month===2 && log==='numberstring'",
    );
}

/// Nested traps use independent guest frames, even with quotas disabled.
/// Exhaustion on the same path bypasses JavaScript catch clauses.
#[test]
fn nested_traps() {
    let script = "
        let count=64;
        const bag=new Proxy({}, {get(t,k,r){
            if(k==='hour') {
                if(count>0) {count--;return Temporal.PlainTime.from(r).hour}
                return 13;
            }
        }});
        try {Temporal.PlainTime.from(bag).hour===13 && count===0}
        catch(e) {false}";
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(8));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
