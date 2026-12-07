//! Typed callback methods through ordinary guest frames.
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

/// Callbacks receive the original array, chosen receiver and live element.
#[test]
fn visits_and_short_circuits() {
    cases(&[
        "var a=new Float64Array([2,3,4]); var receiver={}, seen=''; \
         var r=a.forEach(function(x,i,view) { if (view !== a || this !== receiver) throw 8; \
           seen+=i+':'+x+';'; if (!i) view[1]=7; }, receiver); \
         seen==='0:2;1:7;2:4;' && r===undefined",
        "var a=new Int16Array([1,2,3]); var n=0; \
         !a.every(function(x){ n++; return x<2; }) && \
         a.some(function(x){ n++; return x===1; }) && n===3",
        "var a=new Int8Array(0); function no(){throw 8;} \
         a.find(no)===undefined && a.findLastIndex(no)===-1 && !a.some(no) && a.every(no)",
        "var a=new Uint8Array([1]); var value={}; var result; \
         try { a.forEach(function(){throw value;}); } catch (e) {result=e;} result===value",
        "var a=new Uint8Array(1);Object.defineProperty(a,'length',{get:function(){throw 1;}}); \
         a.every(function(v){return v===0;})",
    ]);
}

/// Reverse searches preserve the element read before the predicate ran.
#[test]
fn searches() {
    cases(&[
        "var a=new Uint8Array([1,2,3,2]); var two=function(x){return x===2;}; \
         a.findIndex(two)===1 && a.findLastIndex(two)===3 && a.findLast(two)===2 && \
         a.find(function(x,i) { a[i]=9; return true; })===1 && a[0]===9",
        "var a=new BigInt64Array([1n,2n,3n]); a.findLast(function(x){return x<3n;})===2n",
    ]);
}

/// Reductions distinguish omitted and explicit undefined initial values.
#[test]
fn reductions() {
    cases(&[
        "var a=new Uint8Array([1,2,3]); var ids=''; \
         var fold=function(acc,x,i,v) { 'use strict'; if(this!==undefined || v!==a)throw 9; ids+=i;return acc*10+x; }; \
         a.reduce(fold)===123 && a.reduceRight(fold,7)===7321 && ids==='12210'",
        "var a=new Uint8Array(0);function f(){throw 7;} var n=0; \
         try{a.reduce(f);}catch(e){if(e instanceof TypeError)n++;} \
         try{a.forEach(null);}catch(e){if(e instanceof TypeError)n++;} \
         n===2 && a.reduceRight(f,undefined)===undefined && new Uint8Array([8]).reduce(f)===8",
        "var a=new BigUint64Array([8n,3n]);a.reduce(function(x,y){return x-y;})===5n",
    ]);
}

/// Captured traversal does not extend on growth or skip positions that
/// become inaccessible. Detached receivers reject new traversals.
#[test]
fn resize_and_detach() {
    cases(&[
        "var b=new ArrayBuffer(3,{ maxByteLength: 5 }); var a=new Uint8Array(b), out=''; \
         a.forEach(function(x,i){out+=x; if(i===0)b.resize(1); if(i===1){b.resize(5);a[2]=7;} }); \
         out==='0undefined7'",
        "var a=new Uint8Array([3,1]); var detached=false; \
         var i=a.findIndex(function(v){ if(v===3) a.buffer.transfer(); return v===undefined; }); \
         try{a.every(function(){return true;});}catch(e){detached=e instanceof TypeError;} i===1 && detached",
        "var b=new ArrayBuffer(2,{ maxByteLength: 3 });var a=new Uint8Array(b,0,2); b.resize(1); var n=0; \
         try{a.some(function(){throw 7;});}catch(e){if(e instanceof TypeError)n++;} \
         try{a.find.call([1],function(){return true;});}catch(e){if(e instanceof TypeError)n++;} n===2",
    ]);
}

/// Nested callbacks must stay on the explicit guest stack.
#[test]
fn small_stack() {
    std::thread::Builder::new().stack_size(128*1024).spawn(|| {
        cases(&["var a=new Uint8Array([1]); var n=220;function f(){return !n || (--n>=0 && a.every(f));} a.every(f) && n===0"]);
    }).unwrap().join().unwrap();
}
