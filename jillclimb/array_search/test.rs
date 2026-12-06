//! Array built-ins reached through compiled JavaScript.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Sparse searches call Has before Get. Dense searches never
/// consult Has, and an out-of-range at does neither.
#[test]
fn presence_and_order() {
    let setup = "let s='', p=new Proxy({ length: 3, 1: 7 }, {
         has(t,k){s+='h'+k;return k in t},
         get(t,k,r){if(r!==p)throw 1;s+='g'+k;return t[k]}
    }), a=Array.prototype; ";
    for operation in [
        "a.indexOf.call(p,7)===1 && s==='glengthh0h1g1'",
        "a.lastIndexOf.call(p,7)===1 && s==='glengthh2h1g1'",
        "a.indexOf.call(p,undefined)===-1 && s==='glengthh0h1g1h2'",
        "a.includes.call(p,undefined) && s==='glengthg0'",
        "a.at.call(p,-2)===7 && s==='glengthg1'",
        "a.at.call(p,3)===undefined && s==='glength'",
    ] {
        check(&format!("{setup}{operation}"));
    }
}

/// Each presence trap may change the subsequent lookup or throw.
/// A fresh Get must start at the original receiver.
#[test]
fn live_lookup() {
    for script in [
        "let p=new Proxy({},{
             has(){ Object.defineProperty(o,'0',{ value: 7 }); return true },
             get(){ throw 9 }
         });
         let o=Object.create(p);
         Object.defineProperty(o,'length',{ value: 1 });
         Array.prototype.indexOf.call(o,7)===0",
        "let t={}, n=0,p=new Proxy({ length: 2 },{
             has(){throw t},get(o,k){n++;return o[k]}
         });
         try{Array.prototype.lastIndexOf.call(p,2);false}
         catch(e){e===t && n===1}",
        "let p=new Proxy({ length: 1 },{has(){return true}});
         Reflect.get=function(){throw 0};
         Reflect.has=function(){throw 1};
         Array.prototype.indexOf.call(p,undefined)===0",
        "let arg={valueOf(){throw 2}}, x=true;
         x=x && ![].includes(7,arg) && [].indexOf(7,arg)===-1 &&
           [].lastIndexOf(7,arg)===-1;
         try{[].at(arg);false}catch(e){x && e===2}",
    ] {
        check(script);
    }
}

/// A getter exposing a primitive box can install an own property
/// which a later sparse lookup must observe through the same box.
#[test]
fn primitive_receiver() {
    for script in [
        "let captured;
         Object.defineProperty(Number.prototype,'length',{ value: 2 });
         Object.defineProperty(Number.prototype,'0',{get(){
            'use strict'; captured=this; this[1]=7; return 4
         }});
         Array.prototype.indexOf.call(3,7)===1 &&
           typeof captured==='object' && captured.valueOf()===3",
        "Array.prototype.lastIndexOf.call('αβγβ','β')===3 &&
           Array.prototype.includes.call('abc','c',1)",
        "let a=[123456789123456789n, 'a'+'b'];
         a.includes(123456789123456788n+1n) && a.indexOf('ab')===1",
    ] {
        check(script);
    }
}

/// Full-length array-like searches retain the exact property key at
/// the largest permitted index and stop at their first matching value.
#[test]
fn large_indices() {
    check(
        "let p={length: Infinity, '9007199254740990': 7}, a=Array.prototype; \
         a.at.call(p,-1)===7 && a.at.call(p,Infinity)===undefined && \
         a.indexOf.call(p,7,-1)===9007199254740990 && \
         a.lastIndexOf.call(p,7)===9007199254740990 && \
         a.lastIndexOf.call(p,7,-Infinity)===-1 && !a.includes.call(p,7,Infinity)",
    );
}

/// A proxy hiding an element never receives a sparse Get. A dense
/// search gets the element and compares NaN by `SameValueZero`.
#[test]
fn observable_absence() {
    check(
        "let names='', p=new Proxy({ length: 1},{ \
           get(t,k){if(k==='length')return 1; names+='g';return NaN}, \
           has(){names+='h';return false}}), a=Array.prototype; \
         a.indexOf.call(p,undefined)===-1 && a.includes.call(p,NaN) && \
         !a.includes.call(p,undefined) && names==='hgg'",
    );
    check(
        "let p=new Proxy([5],{has(){throw 4}}), a=Array.prototype; \
         try{a.indexOf.call(p,5,Symbol());false} \
         catch(e){e instanceof TypeError && a.at.call(p,-1.5)===5}",
    );
}

/// A single explicit fuel limit halts a sparse search before
/// exhaustion becomes observable to a guest catch handler.
#[test]
fn bounded_search() {
    use jillclimb::{ExecutionError, Fault, Limit, Resource};
    let source = "try{Array.prototype.indexOf.call({ length: 1000000},7)}catch(e){true}";
    let mut policy = Policy::permissive();
    let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Fuel, Limit::Finite(1_000_000));
    let short = run(compile(
        &Local,
        "try{Array.prototype.indexOf.call({ length: 1},7)}catch(e){true}",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&short)).unwrap(),
        Value::Number(-1.0)
    );
    assert!(matches!(
        run(Realm::new(&Local, &policy).execute(&script)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
    ));
}
