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

/// Typed methods use intrinsic length even with a conflicting property.
/// Borrowed Array methods use that property but read the same live bytes.
#[test]
fn typed_length_and_indices() {
    check(
        "var a = new Uint8Array([7,8]); \
         Object.defineProperty(a, 'length', {value: 4}); Uint8Array.prototype[2]=9; \
         a.join('-') === '7-8' && Array.prototype.join.call(a, '-') === '7-8--' && \
         a.toString === Array.prototype.toString && a.toString() === '7,8'",
    );
    check(
        "BigInt.prototype.toString = function(){throw 17}; \
         var a = new BigUint64Array([-1n, 0n]); \
         a.join(2n) === '1844674407370955161520' && a.toString() === '18446744073709551615,0'",
    );
}

/// Separator conversion can resize or detach a validated view. A second
/// invocation rejects the now-detached receiver before converting again.
#[test]
fn typed_separator_effects() {
    check(
        "var b = new ArrayBuffer(4, {maxByteLength: 8}), a = new Uint8Array(b); \
         a.set([1,2,3,4]); var n=0; \
         var first = a.join({toString:function(){b.resize(2);a[1]=7;return '-'}}); \
         var sep = {toString:function(){n++;b.transfer();return '*'}}; \
         var second = a.join(sep); \
         try { a.join(sep); false } catch(e) { \
            e instanceof TypeError && n === 1 && first === '1-7--' && second === '*' \
         }",
    );
    check(
        "var sep={toString:function(){throw 17}}, n=0; \
         try { Uint8Array.prototype.join.call([],sep); } catch(e) { if(e instanceof TypeError) n++; } \
         try { new Int32Array(0).join(sep); } catch(e) { if(e===17) n++; } n===2",
    );
}

/// Locale invocations receive each primitive, locales and options. Later
/// reads see earlier writes, and missing elements skip the locale call.
#[test]
fn typed_locale_effects() {
    check(
        "var a = new Int8Array([1,2,3]), opts={}, n=0; \
         Number.prototype.toLocaleString=function(lang,o){'use strict'; \
            if(o!==opts || lang!=='en' || typeof this!=='number') throw 42; \
            if (++n===1) a[1]=8; else a.buffer.transfer(); return this; \
         }; a.toLocaleString('en',opts)==='1,8,' && n===2",
    );
    check(
        "var a = new BigInt64Array([-2n,3n]); \
         BigInt.prototype.toLocaleString=function(){'use strict'; return this+1n}; \
         a.toLocaleString() === '-1,4'",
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
