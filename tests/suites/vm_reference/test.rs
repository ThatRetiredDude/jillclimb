//! Property effects observed through the embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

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
        "let calls=0, obj={}, key={toString(){ ++calls; return 97*103; }};\
         obj[key]=1; obj[9991n]+=2; let value=obj[key];\
         delete obj[key] && value===3 && calls===3 && obj[9991]===undefined",
        "let obj=Object.create({get 23(){return this}}); obj[23]===obj && obj[23n]===obj",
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

/// A block function's global binding is already selected. Only the
/// assignment checks presence and calls the inherited setter trap.
#[test]
fn block_function_proxy() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        "globalThis.alias = 0; true",
        "if (!delete globalThis.alias) throw 1;
         let log = '';
         Object.setPrototypeOf(globalThis, new Proxy({}, {
             has(t, key) { if (key === 'alias') log += 'h'; return false; },
             set(t, key, value, receiver) {
                 if (receiver === globalThis && key === 'alias') log += 's' + value();
                 return false;
             }
         }));
         { function alias() { return 7; } }
         log === 'hs7' && !Object.hasOwn(globalThis, 'alias')",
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

/// Intercepted references preserve keys, their conversion order and the
/// actual receiver even if guest code overwrites public Reflect methods.
#[test]
fn proxy_references() {
    for source in [
        "var key=Symbol(), trace=0, value={}, handler={
            get(t,k,r){if(k===key&&r===child&&this===handler){trace=1;return value}},
            set(t,k,v,r){if(k==='9'&&r===child&&v===value)trace=10*trace+2;return true},
            deleteProperty(t,k){if(k===key)trace=10*trace+3;return true}
         };
         var p=new Proxy({},handler), child=Object.create(p);
         Reflect.get=Reflect.set=Reflect.deleteProperty=function(){throw 8};
         child[key]===value && (child[9n]=value)===value &&
             delete child[key] && delete p[key] && trace===123",
        "var trace=0, p=new Proxy({},{
             get(t,k,r){if(r===5&&k==='17'){trace=1;return 4}},
             set(t,k,v,r){if(r===5&&k==='17'&&v===7){trace=trace*10+2} return true},
             deleteProperty(){throw 3}
         });
         Object.setPrototypeOf(Number.prototype,p);
         var n=5; (n[17]+=3)===7 && delete n[17] && trace===12",
        "var trace=0, p=Proxy.revocable({},{});
         var key={toString(){trace=trace*10+2;p.revoke();return 'x'}};
         try{p.proxy[key]=(trace=1); false}catch(e){trace===12&&e instanceof TypeError}",
        "var p=new Proxy({}, {set(){return false},deleteProperty(){return false}});
         (p.x=5)===5 && (delete p.x)===false",
        "'use strict';var n=0;
         var p=new Proxy({}, {set(){return false},deleteProperty(){return false}});
         try{p.x=5}catch(e){if(e instanceof TypeError)n++}
         try{delete p.x}catch(e){if(e instanceof TypeError)n++} n===2",
        "var n=0,t={};Object.defineProperty(t,'x',{ value: 4 });
         var p=new Proxy(t,{get(){return 3},set(){return true},deleteProperty(){return true}});
         try{p.x}catch(e){if(e instanceof TypeError)n++}
         try{p.x=9}catch(e){if(e instanceof TypeError)n++}
         try{delete p.x}catch(e){if(e instanceof TypeError)n++}
         n===3 && t.x===4",
    ] {
        let program = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap_or_else(|error| panic!("{source} failed compilation with {error}"));
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let value = run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed with {error}"));
            assert_eq!(value, Value::Boolean(true), "{source}");
        }
    }
}

/// Forwarding through many proxies consumes guest frames on a bounded
/// native stack. A guest catch cannot swallow frame exhaustion.
#[test]
fn proxy_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "var p={ v: 7 }, h={}; for(var i=0;i<240;i++)p=new Proxy(p,h);
            try{p.v===7}catch(e){false}";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(64));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
