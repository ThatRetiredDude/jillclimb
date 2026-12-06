#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Join reads live elements after separator conversion, including
/// inherited data. Absent and nullish elements contribute empty fields.
#[test]
fn join() {
    check(
        "let a=new Array(4); Array.prototype[1]=7; a[2]=null; a[3]=true;\
           a.join()===',7,,true' && a.join(null)==='null7nullnulltrue'",
    );
    check(
        "let a=[1,2];let sep={toString:function(){a[0]=3;a[2]=4;return '-'}};\
           a.join(sep)==='3-2' && a.length===3",
    );
    check(
        "let o={toString:function(){return undefined}};\
           [o,null,19n].join('/')==='undefined//19'",
    );
    check(
        "let mark={}; let sep={toString:function(){throw mark}}; \
           try{[].join(sep);false}catch(e){e===mark}",
    );
    check(
        "let mark={};let read=false;let x={length:2,get 0(){throw mark},get 1(){read=true}};\
           try{Array.prototype.join.call(x);false}catch(e){e===mark && !read}",
    );
}

/// Array string conversion calls the live join method with zero arguments.
/// A non-callable join falls back to the original object tag operation.
#[test]
fn to_string() {
    check("let a=[1,[2,3],4]; a.toString()==='1,2,3,4'");
    check("let a=[2];a.join=function(){return this===a && arguments.length===0};a.toString()");
    check(
        "let a=[2]; a.join=null;Object.prototype.toString=function(){return 'wrong'};\
           a[Symbol.toStringTag]='Special'; a.toString()==='[object Special]'",
    );
}

/// Locale conversion passes both locale arguments, preserves the receiver,
/// and stringifies method results even when the result is nullish.
#[test]
fn locales() {
    check(
        "let n=0; let e={get toLocaleString(){return f}};\
           function f(a,b){n=this===e && arguments.length===2 ? a*b : 0;return null}\
           [e,null].toLocaleString(3,4)==='null,' && n===12",
    );
    check(
        "let x={toLocaleString:function(){return undefined}};\
           [null,x].toLocaleString()===',undefined'",
    );
}

/// A nested join retains its caller's work window. Reloading the same
/// bytecode under a restrictive frame limit still stops outside guest catch.
#[test]
fn nested_storage() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n=80;let p={toString:function(){return --n?[2,p].join(''):'x'}};\
                    try{[2,p].join('').length===81}catch(e){false}";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut limited = Policy::permissive();
            limited.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(8));
            assert!(matches!(
                run(Realm::new(&Local, &limited).execute(&program)),
                Err(jillclimb::ExecutionError::Fault(
                    jillclimb::Fault::Exhausted(jillclimb::Resource::Frames)
                ))
            ));
            assert_eq!(
                run(Realm::new(&Local, &Policy::permissive()).execute(&program)).unwrap(),
                Value::Boolean(true)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
