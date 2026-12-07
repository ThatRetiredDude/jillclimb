//! Guest iteration through intercepted objects and their prototypes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(sources: &[&str]) {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let program = run(compile(&Local, source, options, &policy)).unwrap();
            for limits in [&policy, &Policy::permissive()] {
                let realm = Realm::new(&Local, limits);
                let result = run(realm.execute(&program))
                    .unwrap_or_else(|err| panic!("{err:?} for {source}"));
                assert_eq!(result, Value::Boolean(true), "{source}");
            }
        }
    }
}

/// A prior hidden key shadows prototypes. An absent key does not.
/// No getter or overwritten public method participates in this traversal.
#[test]
fn shadowed_keys() {
    check(&[
        "let names='', base={x:1, missing:2, last:3}, t=Object.create(base);
         let p=new Proxy(t, {
            ownKeys(){return ['x',Symbol(),'missing','y']},
            getOwnPropertyDescriptor(t,k) {
                if(k==='missing')return undefined;
                return {enumerable:k!=='x', configurable:true, get(){throw 1}}
            }
         });
         Reflect.ownKeys=Reflect.getOwnPropertyDescriptor=Reflect.getPrototypeOf=function(){throw 2};
         for (let key in p) names+=key+' ';
         names==='y missing last '",
        "let seen='', p=new Proxy({x:1, y:2}, {}), t=Object.create(p);
         Object.defineProperties(t, {x:{value: 5}, first:{enumerable:true,value:0}});
         for (let key in t) seen+=key+' ';
         seen==='first y '",
        "let child=Object.create(new Proxy({ 0:1 },{})), count=0;
         Object.defineProperty(child,0,{ value:2 });
         for (let k in child) count++;
         count===0",
    ]);
}

/// Each live descriptor is read once it becomes a candidate. A change
/// by the loop body can delete a candidate or replace a later prototype.
#[test]
fn mutation() {
    check(&[
        "let t={first:1, second:2}, p=new Proxy(t, {}), seen='';
         for (let key in p) {
            seen+=key+' ';
            if (key==='first') {delete t.second; t.third=3}
         }
         seen==='first '",
        "let t=Object.create(null), seen='';
         t.own=0;
         let p=new Proxy({added: 1}, {});
         for (let key in t) {
            seen+=key+' ';
            if (key==='own') Object.setPrototypeOf(t,p)
         }
         seen==='own added '",
    ]);
}

/// Integer indices precede named properties. Shrinking or detaching
/// the buffer can invalidate a pending key before its descriptor is read.
#[test]
fn integer_indices() {
    check(&[
        "let a=new Int16Array(2), names='';
         a.tag=7;
         a[Symbol()]=3;
         for (let k in a) names+=k+' ';
         names==='0 1 tag '",
        "let a=new BigUint64Array(2), names='', child=Object.create(a);
         Object.defineProperty(child,'0',{ value:1 });
         Object.defineProperty(a,'extra',{ value:2, enumerable:true });
         for (let k in new Proxy(child,{})) names+=k+' ';
         names==='1 extra '",
        "let b=new ArrayBuffer(4, { maxByteLength:8 }), a=new Uint8Array(b), names='';
         for (let k in a) {
             names+=k;
             if(k==='0') b.resize(2);
         }
         names==='01' && a.length===2",
        "let a=new Float32Array(2), names='';
         a.last=3;
         for (let k in a) {
             names+=k;
             if(k==='0') a.buffer.transfer()
         }
         names==='0last' && a.length===0",
    ]);
}

/// Proxy validation, revocation and arbitrary throws propagate out of
/// the loop. A new iteration in the same realm is unaffected.
#[test]
fn failed_traps() {
    check(&[
        "let count=0, pair=Proxy.revocable({},{}); pair.revoke();
         let bad=new Proxy({},{ownKeys(){return ['a','a']}});
         for (let proxy of [pair.proxy,bad]) {
            try {for (let key in proxy) throw 1}
            catch(e) {if(e instanceof TypeError) count++}
         }
         count===2",
        "let reason={}, caught, n=0, p=new Proxy({x:1,y:2},{
            getOwnPropertyDescriptor(t,k){
                if(k==='y') throw reason;
                return {configurable:true, enumerable:false}
            }
         });
         try {for (let key in p) throw 1} catch (e) {caught=e}
         for (let key in new Proxy({z: 3},{})) n++;
         caught===reason && n===1",
    ]);
}

/// Each nested descriptor call owns a separate shadow list. Exhausting
/// the frame limit remains terminal inside the guest's catch handler.
#[test]
fn nested_iteration() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n=0, total=0, p=new Proxy(Object.create(null),{
                ownKeys(){return ['hidden','x']},
                getOwnPropertyDescriptor(t,k) {
                    if(k==='hidden')return {configurable:true};
                    if(++n<32) {for (let sub in p) total++}
                    return {configurable:true,enumerable:true}
                }
            });
            try {for (let key in p) total++} catch(e){total=-1}
            total===32 && n===32";
            check(&[source]);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(8));
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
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
