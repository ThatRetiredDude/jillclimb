//! Property effects observed through the embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Key conversion occurs once at the correct point relative to RHS and
/// property initializers. Guest exceptions unwind to the source instruction.
#[test]
fn ordering() {
    let policy = Policy::default();
    for source in [
        "let n=0;let obj={};let k={toString:function(){n=n*10+1;return 'p'}};\
         obj[k]=(n=2); n===21 && obj.p===2",
        "let n=0;let obj={ p: 3 };let k={toString:function(){n=n*10+1;return 'p'}};\
         obj[k]+=(n=n*10+2);n===12 && obj.p===15",
        "let n=0;let k={toString:function(){n=1;return 'p'}}; \
         let obj={[k]:n};obj.p===1",
        "let n=0;let k={toString:function(){n=1;return 'p'}};\
         try { null[k]+=(n=2);false } catch(e) {n===0}",
        "let obj={};let key={toString:function(){throw obj}};\
         try {obj[key];false} catch(e) {e===obj}",
        "let obj={};obj[18446744073709551617n]=7;\
         obj['18446744073709551617']===7 && obj[0x10000000000000001n]===7",
        "let n=0;let a=[];let v={valueOf:function(){return ++n===1 ? 4294967298 : 2}};\
         let result=(a.length=v); result===v && n===2 && a.length===2",
        "Array[Symbol.species]===Array",
        "let v=0;let o={get p(){return v},set p(n){v=n}};o.p=2;o.p+=3;v===5",
        "let a={};let o={get p(){throw a}};try{o.p;false}catch(e){e===a}",
        "let a={};let o={set p(v){throw v}};try{o.p=a;false}catch(e){e===a}",
        "let v=0;Object.defineProperty(globalThis,'tmp',{get:function(){return v},\
         set:function(n){v=this===globalThis?n:-1}});tmp=7;typeof tmp==='number' && tmp===7",
        "let a={};Object.defineProperty(globalThis,'tmp',{get:function(){throw a}});\
         try{typeof tmp;false}catch(e){e===a}",
        "let obj={[null]:1,[undefined]:2};obj.null===1 && obj.undefined===2",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Recursive guest property conversions use explicit frames on a small
/// native stack. Exhaustion cannot enter the guest catch handler.
#[test]
fn property_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n=520; let obj={p:'p'}; \
            let k={toString:function(){return --n ? obj[k] : 'p'}};\
            try {obj[k]==='p'} catch(e) {false}";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(1040));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            limited.set(Resource::Frames, Limit::Finite(1041));
            for policy in [&limited, &Policy::permissive()] {
                let realm = Realm::new(&Local, policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Sloppy block functions can publish their alias through an existing
/// global setter, even when the accessor came from a previous program.
#[test]
fn block_function_setter() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        "let result=0;Object.defineProperty(globalThis,'alias',{set:function(f){result=f()}});true",
        "if (true) { function alias(){return 7} } result===7",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Delete is an own-property operation. Key hooks run once and can
/// change the property before deletion. Accessors are never invoked.
#[test]
fn deletion() {
    let policy = Policy::default();
    for source in [
        "let o={get x(){throw 1}}; let n=0;let key={toString:function(){++n;return 'x'}};\
         delete o[key] && n===1 && o.x===undefined",
        "let ran=false;let k={toString:function(){ran=true;return 'x'}};\
         try{delete null[k];false}catch(e){!ran && e instanceof TypeError}",
        "let o={}; let k={toString:function(){throw o}};\
         try{delete o[k];false}catch(e){e===o}",
        "let a=[1,2];delete a[0] && a.length===2 && !(0 in a) && !(delete a.length)",
        "'use strict';try{delete 'ab'[0];false}catch(e){e instanceof TypeError}",
        "let o={};o[9007199254740993n]=1;delete o[9007199254740993n] && o['9007199254740993']===undefined",
        "let k=Symbol();let p={};p[k]=1;let o=Object.create(p);o[k]=2;\
         delete o[k] && delete o[k] && o[k]===1",
        "let o={};let k={toString:function(){Object.defineProperty(o,'x',{value: 2});return 'x'}};\
         !(delete o[k]) && o.x===2",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
        let result = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}
