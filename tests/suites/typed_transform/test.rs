//! Typed-array transformation effects through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}
/// Map constructs before the first read and coerces each callback
/// result before the next read. The result can alias the source.
#[test]
fn map_order() {
    cases(&[
        "var a=new Uint8Array([1,2,3]), trace='', owner={}, receiver={}; \
         Object.defineProperty(a,'constructor',{get:function(){trace+='C';return owner}}); \
         owner[Symbol.species]=function(n){trace+=n; a[0]=10; return a}; \
         var b=a.map(function(x,i,arg){ \
            if(arg!==a||this!==receiver||arguments.length!==3)throw 9; trace+='M'+i; \
            if(i && a[i-1]!==i+10)throw 8; \
            return {valueOf(){trace+='V'+i; a[i+1]=x+1; return x+1}} \
         },receiver); b===a && b[2]===13 && trace==='C3M0V0M1V1M2V2'",
        "var a=new Float64Array([1.5,2.5,-3]), o={}; a.constructor=o; \
         o[Symbol.species]=Uint8ClampedArray; var b=a.map(x=>x); \
         b[0]===2 && b[1]===2 && b[2]===0",
        "var b=new BigUint64Array([2n]);b.map(function(v){return {valueOf(){return -v}}})[0]===18446744073709551614n",
    ]);
}

/// Filter retains the pre-callback values and selects its constructor
/// only after every predicate, even if the last one changes the species.
#[test]
fn filter_order() {
    cases(&[
        "var a=new Int16Array([7,8,9]), receiver={}, o={}, trace=''; \
         a.constructor=null; \
         o[Symbol.species]=function(n){trace+=n;return new Int32Array([0,0,10])}; \
         var b=a.filter(function(x,i,source){ \
           if(this!==receiver||source!==a||arguments.length!==3)throw 1; \
           trace+=i; a[i]=0; if(i===2)a.constructor=o; \
           if(i===1)return 0; return {valueOf(){throw 2}}; \
         },receiver); trace==='0122' && b[0]===7 && b[1]===9 && b[2]===10 && a[0]===0",
        "var a=new BigInt64Array([7n,-1n]), o={}; a.constructor=o; \
         o[Symbol.species]=BigUint64Array;var b=a.filter(x=>x<0n); \
         b.length===1 && b[0]===18446744073709551615n",
        "var a=new Uint8Array(0), calls=0; \
         Object.defineProperty(a,'constructor',{get:function(){calls++;return undefined}}); \
         a.filter(()=>1).length===0 && a.map(()=>1).length===0 && calls===2",
    ]);
}

/// A captured traversal continues to call the callback for positions
/// that disappear. Writing undefined to a `BigInt` result then throws.
#[test]
fn disappearing_elements() {
    cases(&[
        "var b=new ArrayBuffer(3,{ maxByteLength: 4 }), a=new Uint8Array(b), log=''; a[0]=9; \
        var r=a.map(function(x,i){ log+=x;if(i===0)b.resize(1); if(i===1){b.resize(4);a[2]=7;}return x}); \
        r.length===3 && r[0]===9 && r[1]===0 && r[2]===7 && log==='9undefined7'",
        "var a=new Float32Array([4,2]), log=''; \
        var r=a.filter(function(x,i){log+=x; if(!i)a.buffer.transfer();return true}); \
        log==='4undefined' && r.length===2 && r[0]===4 && Number.isNaN(r[1])",
        "var a=new BigInt64Array([7n,8n]), target=new BigInt64Array(2), o={};a.constructor=o; \
        o[Symbol.species]=function(n){return target}; \
        try{a.filter(function(x,i){if(!i)a.buffer.transfer();return true});false} \
        catch(e){e instanceof TypeError && target[0]===7n && target[1]===0n}",
    ]);
}

/// Bad callbacks reject before construction, map checks its result
/// before calling the mapper, and a filter throw skips construction.
#[test]
fn failed_callbacks_or_construction() {
    cases(&[
        "var a=new Uint8Array(2),calls=0;Object.defineProperty(a,'constructor',{get:function(){throw 3}}); \
         try{a.map(2)}catch(e){if(e instanceof TypeError)calls++} \
         try{a.filter(null)}catch(e){if(e instanceof TypeError)calls++} \
         try{a.filter(function(){throw 4})}catch(e){if(e===4)calls++} \
         try{a.map(function(){throw 5})}catch(e){if(e===3)calls++} calls===4",
        "var a=new Int16Array(2), o={}, calls=0; a.constructor=o; \
         o[Symbol.species]=function(n){return new Float64Array(1)}; \
         try{a.map(function(){throw 7})}catch(e){if(e instanceof TypeError)calls++} \
         o[Symbol.species]=BigInt64Array; \
         try{a.filter(function(){calls++;return false})}catch(e){if(e instanceof TypeError)calls++} \
         calls===4",
        "var a=new Uint32Array([1,2,3]),o={};a.constructor=o; o[Symbol.species]=function(n){return a}; \
         try{a.map(function(x,i){if(i===1)throw 4;return 8});false} \
         catch(e){e===4 && a[0]===8 && a[1]===2}",
    ]);
}

/// Species lookup retains the original receiver across a get trap,
/// even if the public Reflect method was replaced.
#[test]
fn intercepted_species() {
    cases(&[
        "var a=new Uint8Array([1,2]), trace='', o=new Proxy({}, {get(t,k,r){ \
           if(k!==Symbol.species || r!==o)throw 1;trace+='s';return Float32Array}}); \
        a.constructor=o; Reflect.get=function(){throw 3}; \
        var r=a.map(function(x,i){trace+=i;return x+0.5}); \
        trace==='s01' && r[0]===1.5 && r[1]===2.5",
    ]);
}

/// Nested filters retain independent scratch windows on the guest
/// stack and release the selected values when each filter completes.
#[test]
fn nested_filters() {
    std::thread::Builder::new().stack_size(128*1024).spawn(|| {
        cases(&["var a=new Uint8Array([1,2]), n=110; function f(x,i){if(i===0||!n)return true;n--;return a.filter(f)[0]===1} \
                 a.filter(f)[1]===2 && n===0"]);
    }).unwrap().join().unwrap();
}

/// Mapping checks content types before invoking any callback. Once
/// admitted, even an aliased write coerces its result before checking bounds.
#[test]
fn aliased_map_rechecks_bounds_after_conversion() {
    cases(&[
        "var a=new BigInt64Array(1), o={}, calls=0; a.constructor=o; \
         o[Symbol.species]=Uint8Array; \
         try{a.map(()=>{calls++;return 1});false} \
         catch(e){e instanceof TypeError && calls===0}",
        "var b=new ArrayBuffer(4,{ maxByteLength: 4 }), a=new Uint8Array(b,1), o={}, log=''; \
         a[0]=1; a[1]=2; a.constructor=o; o[Symbol.species]=function(){return a}; \
         var r=a.map(function(x,i){ \
            log+='m'+x; if(i===1)b.resize(1); \
            return {valueOf(){log+='v'+i; if(i===2)b.resize(4); return 7+i}} \
         }); r===a && r[1]===0 && r[2]===9 && log==='m1v0m2v1mundefinedv2'",
    ]);
}
