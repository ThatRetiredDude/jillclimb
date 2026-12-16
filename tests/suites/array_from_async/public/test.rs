//! Array.fromAsync effects and job delivery through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source} failed compilation with {err:?}"));
    run(realm.execute(&program))
        .unwrap_or_else(|err| panic!("{source} failed execution with {err:?}"))
}

fn drain(realm: &Realm<'_, Local>, max: usize) {
    for _ in 0..max {
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(execute(&realm, source), Value::Boolean(true), "{source}");
        drain(&realm, 64);
        assert_eq!(execute(&realm, "ok"), Value::Boolean(true), "{source}");
    }
}

/// Recreate one branch between every pair of jobs. The live branch keeps
/// the same captured factory, argument window and pending error throughout.
fn check_parked(jobs: usize, source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(execute(&live, source), Value::Boolean(true));
            let mut data = Output::new(encoding);
            let mut saved = live.snapshot(&mut data).unwrap();
            for resource in [Resource::Frames, Resource::Jobs] {
                let limit = saved.budget().used(resource).checked_sub(1).unwrap();
                let mut restricted = Policy::permissive();
                restricted.set(resource, Limit::Finite(limit));
                assert!(matches!(
                    run(Realm::restore(&Local, &restricted, &saved, &mut data.input())),
                    Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource
                ));
            }
            for step in 0..=jobs {
                let copy = run(Realm::restore(
                    &Local,
                    &Policy::permissive(),
                    &saved,
                    &mut data.input(),
                ))
                .unwrap();
                for realm in [&live, &copy] {
                    assert_eq!(run(realm.run_next_job()).unwrap(), step < jobs, "{source}");
                }
                if step == jobs {
                    assert_eq!(saved.budget().used(Resource::Frames), 0);
                    assert_eq!(saved.budget().used(Resource::Jobs), 0);
                    for realm in [&live, &copy] {
                        assert_eq!(execute(realm, "ok"), Value::Boolean(true), "{source}");
                    }
                    break;
                }
                data = Output::new(encoding);
                saved = copy.snapshot(&mut data).unwrap();
                let mut expected = Output::new(encoding);
                let checkpoint = live.snapshot(&mut expected).unwrap();
                assert!(data.bytes() == expected.bytes(), "job {step}, {source}");
                assert_eq!(saved.budget().policy(), checkpoint.budget().policy());
                for &resource in Resource::ALL {
                    assert_eq!(
                        saved.budget().used(resource),
                        checkpoint.budget().used(resource),
                        "job {step}, {resource:?}"
                    );
                }
            }
        }
    }
}

/// A genuine async iterator is acquired before construction. Only the
/// result of next is awaited. Its unmapped value retains its identity.
#[test]
fn async_iterator_order() {
    check(
        "var ok=false, s={}, a={}, i=0, trace=0, p=Promise.resolve(7);
         function mark(v){trace=10*trace+v}
         var iter={ get next(){
             mark(3);
             return function(){
                 if(this!==iter||arguments.length)throw 1;
                 mark(5);
                 if(i++)return {done:true,get value(){throw 2}};
                 return {then(resolve){mark(6);resolve({value:p})}}
             }
         }};
         Object.defineProperty(s,Symbol.asyncIterator,{get(){
             mark(1);
             return function(){mark(2);return this===s && iter}
         }});
         Object.defineProperty(s,Symbol.iterator,{get(){throw 3}});
         function C(){
             mark(4);
             if(arguments.length)throw 4;
             Object.defineProperty(iter,'next',{value:0});
             return a
         }
         var pending=Array.fromAsync.call(C,s);
         pending.then(v=>{ok=v===a&&v.length===1&&v[0]===p&&trace===1234565});
         pending instanceof Promise && trace===12345 && !ok",
    );
}

/// A nullish async method falls back to the synchronous iterator. The
/// wrapper awaits each value before invoking the optional mapper.
#[test]
fn sync_fallback() {
    check(
        "var ok=false, a=[Promise.resolve(40),2], self={};
         a[Symbol.asyncIterator]=null;
         Array.fromAsync(a,function(v,i){
             if(this!==self||arguments.length!==2)throw 1;
             return Promise.resolve(v+i)
         },self).then(v=>{ok=v.length===2&&v[0]===40&&v[1]===3});
         !ok",
    );
    check_parked(
        9,
        "var ok=false;
         Array.fromAsync('a🦭b').then(v=>{ok=v.length===3&&v[1]==='🦭'});
         !ok",
    );
}

/// Array-like length is captured once. Items and mapped values each
/// yield a job, and later reads observe mutations by earlier mappers.
#[test]
fn array_like_jobs() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "var ok=false, trace=0, target={}, items={
        get length(){trace=1;return 2}, get 0(){trace=10*trace+3;return 20}
     };
     function C(n){trace=10*trace+2;if(n!==2||arguments.length!==1)throw 1;return target}
     Array.fromAsync.call(C,items,function(v,i){
        trace=10*trace+4+i;
        items[1]=22;
        return v
     }).then(a=>{ok=a===target&&a.length===2&&a[0]===20&&a[1]===22});
     trace";
    assert_eq!(execute(&realm, source), Value::Number(123.0));
    for trace in [1234.0, 1234.0, 12345.0, 12345.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(execute(&realm, "trace"), Value::Number(trace));
        assert_eq!(execute(&realm, "ok"), Value::Boolean(false));
    }
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(execute(&realm, "ok"), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A custom constructor can return the input itself. Restoring after
/// the mapper changes length must preserve the recorded length and cycle.
#[test]
fn indexed_source_as_destination() {
    check_parked(
        3,
        "var ok=false, trace='', s={0:7,length:1};
         function C(n){if(n!==1)throw 1; trace+='C'; return s}
         Array.fromAsync.call(C,s,(v,k)=>{
             if(v!==7||k!==0)throw 2;
             trace+='M'; s.length=0; return s
         }).then(v=>{ok=v===s&&s[0]===s&&s.length===1&&trace==='CM'});
         !ok && trace==='C'",
    );
}

/// The iterator is also the destination. Refusing a write closes it
/// once and a rejected return preserves the original `TypeError`.
#[test]
fn frozen_iterator_as_destination() {
    check_parked(
        4,
        "var ok=false, trace='', token={};
         var s={
             [Symbol.asyncIterator](){trace+='A'; return this},
             next(){if(trace!=='AC')throw token; trace+='N'; return {value:this}},
             return(){trace+='R'; return Promise.reject(token)}
         };
         Object.defineProperty(s,'0',{value:-0});
         function C(){trace+='C'; return s}
         Array.fromAsync.call(C,s,(v,k)=>{
             if(v!==s||k!==0)throw token;
             trace+='M'; return s
         }).then(null,e=>{
             ok=e instanceof TypeError&&e!==token&&trace==='ACNMR'&&
                Object.is(s[0],-0)&&!Object.hasOwn(s,'length')
         });
         !ok && trace==='ACN'",
    );
}

/// An invalid mapper rejects before method lookup. Invalid async
/// methods reject without consulting the synchronous protocol.
#[test]
fn immediate_rejections() {
    check(
        "var ok=false, s={}, seen=0;
         Object.defineProperty(s,Symbol.asyncIterator,{get(){seen++;return 3}});
         Object.defineProperty(s,Symbol.iterator,{get(){throw 1}});
         Array.fromAsync(s,null).then(null,e=>{ok=e instanceof TypeError&&seen===0});
         seen===0 && !ok",
    );
    check(
        "var ok=false, s={};
         s[Symbol.asyncIterator]=3;
         Object.defineProperty(s,Symbol.iterator,{get(){throw 1}});
         Array.fromAsync(s).then(null,e=>{ok=e instanceof TypeError});!ok",
    );
}

/// A mapper rejection closes the iterator using the current return
/// method. A rejected close is awaited and preserves the first error.
#[test]
fn late_async_close() {
    check_parked(
        5,
        "var ok=false, token={}, trace=0, s={next(){return {value:7}}};
         s[Symbol.asyncIterator]=function(){return this};
         Array.fromAsync(s,function(v){
             trace=v;
             s.return=function(){
                 trace=trace*10+2;
                 return {then(resolve,reject){trace=trace*10+3;reject(9)}}
             };
             return Promise.reject(token)
         }).then(null,e=>{ok=e===token&&trace===723});
         trace===0 && !ok",
    );
}

/// Forks can settle the same pending return differently. Each must retain
/// the mapper's rejection by identity without calling return again.
#[test]
fn fork_pending_close() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(
        &realm,
        "const gate=Promise.withResolvers(), token={};
         let trace='';
         const source={
           [Symbol.asyncIterator](){return this},
           next(){trace+='N'; return {value:1}},
           return(){trace+='R'; return gate.promise}
         };
         Array.fromAsync(source,()=>Promise.reject(token))
           .then(()=>trace+='!', e=>trace+=e===token?'E':'?');",
    );
    drain(&realm, 2);
    assert_eq!(execute(&realm, "trace==='NR'"), Value::Boolean(true));
    let mut data = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut data).unwrap();
    for settle in ["gate.resolve({})", "gate.resolve(0)", "gate.reject({})"] {
        let fork = run(Realm::restore(&Local, &policy, &saved, &mut data.input())).unwrap();
        execute(&fork, settle);
        drain(&fork, 2);
        assert_eq!(
            execute(&fork, "trace==='NRE'"),
            Value::Boolean(true),
            "{settle}"
        );
    }
}

/// Synchronous `PromiseResolve` failure before the first suspension
/// rejects the original promise and does not close a failed next step.
#[test]
fn abrupt_await() {
    check(
        "var ok=false, token={}, closed=false, p=Promise.resolve({});
         Object.defineProperty(p,'constructor',{get(){throw token}});
         var s={next(){return p},return(){closed=true}};
         s[Symbol.asyncIterator]=function(){return this};
         var result=Array.fromAsync(s);
         result.then(null,e=>{ok=e===token&&!closed});
         result instanceof Promise && !ok",
    );
}

/// A ready value still requires a job, and the caller cannot catch
/// quota exhaustion even when every other limit is disabled.
#[test]
fn job_limit() {
    let program = run(compile(
        &Local,
        "try{Array.fromAsync({ length: 1 })}catch(e){false}",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(0));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        policy.set(Resource::Jobs, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&program)).unwrap();
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// An indexed getter re-enters the factory before its caller can park.
/// Later jobs resume all the independent frames on a small native stack.
#[test]
fn nested_getters() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(
                &realm,
                "var answer;
                 function next(n){
                     return Array.fromAsync({length:1,get 0(){
                         return n===0 ? 0 : next(n-1).then(a=>a[0]+1)
                     }})
                 }
                 next(128).then(a=>answer=a[0])",
            );
            drain(&realm, 258);
            assert_eq!(execute(&realm, "answer"), Value::Number(128.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A rejected element of a synchronous iterator runs its close method.
/// Rejection of a genuine async next result does not trigger close.
#[test]
fn rejected_steps() {
    check(
        "var ok=false, token={}, calls=0;
         var src={next(){return {value:Promise.reject(token)}},
                  return(){calls++;throw 9}};
         src[Symbol.iterator]=function(){return this};
         Array.fromAsync(src).then(null,e=>{ok=e===token&&calls===1});
         !ok && calls===0",
    );
    check(
        "var ok=false, token={}, calls=0;
         var src={next(){return Promise.reject(token)},return(){calls++;throw 9}};
         src[Symbol.asyncIterator]=function(){return this};
         Array.fromAsync(src).then(null,e=>{ok=e===token&&calls===0});
         !ok && calls===0",
    );
}

/// Failed property creation closes the iterator. Failure to set the
/// final length after a done result cannot call return.
#[test]
fn destination_errors() {
    check_parked(
        3,
        "var ok=false, calls=0;
         var src={next(){return {value:1}},return(){calls++;return {}}};
         function C(){return Object.preventExtensions({})}
         src[Symbol.asyncIterator]=function(){return this};
         Array.fromAsync.call(C,src).then(null,e=>{ok=e instanceof TypeError&&calls===1});
         !ok",
    );
    check(
        "var ok=false, calls=0, token={};
         var src={next(){return {done:true}},return(){calls++;return {}}};
         function C(){return {set length(v){throw token}}}
         src[Symbol.asyncIterator]=function(){return this};
         Array.fromAsync.call(C,src).then(null,e=>{ok=e===token&&calls===0});
         !ok",
    );
}

/// Await uses intrinsic promises even when a guest replaces Promise.resolve.
/// Thenables produced by the source, mapper and custom result resolve in order.
#[test]
fn intrinsic_thenables() {
    check_parked(
        6,
        "var ok=false, trace=0, context={};
         function mark(n){trace=trace*10+n}
         Promise.resolve=function(){throw 9};
         var items={length:1,0:{then(r){mark(2);r(4)}}};
         function C(n){if(n===1)mark(1);return {then(r){
             if(this.length===1&&this[0]===11)mark(5);r(9)
         }}}
         function map(v,k){if(this===context&&v===4&&k===0)mark(3);
             return {then(r){mark(4);r(11)}}
         }
         var p=Array.fromAsync.call(C,items,map,context);
         p.then(v=>{ok=v===9&&trace===12345});
         trace===1",
    );
}

/// Acquiring a non-callable next method still precedes construction.
/// Failure occurs on the first call without closing the iterator.
#[test]
fn noncallable_next() {
    for protocol in ["asyncIterator", "iterator"] {
        check(&format!(
            "var ok=false, trace=0, items={{}};
             items[Symbol.{protocol}]=function(){{return {{
               get next(){{trace=1;return null}},
               get return(){{trace=7;throw 7}}
             }}}};
             function C(){{trace=trace*10+2}}
             Array.fromAsync.call(C,items).then(undefined,e=>{{
                 ok=e instanceof TypeError && trace===12
             }});
             trace===12",
        ));
    }
}

/// A nested factory returns a promise to its parent mapper. Each
/// continuation retains the source, destination and original argument.
#[test]
fn nested_mapper() {
    check_parked(
        9,
        "var ok=false, trace=0;
         var nested=function(n,i) {
             trace=trace*10+n;
             return Array.fromAsync({0:n,length:1},v=>v+i)
         };
         Array.fromAsync({0:2,1:3,length:2},nested).then(a=>{
             ok=a.length===2&&a[0][0]===2&&a[1][0]===4&&trace===23
         });
         trace===0",
    );
}

/// Intercepted source reads precede the mapper. The destination's
/// intercepted writes complete before promise resolution reads then.
#[test]
fn intercepted_async_factory() {
    check(
        "var ok=false, log='', raw={};
         var items=new Proxy({}, {get(t,k,r){
           if(r!==items)throw 1;
           if(k===Symbol.asyncIterator){log+='A';return null}
           if(k===Symbol.iterator){log+='I';return null}
           if(k==='length'){log+='L';return 1}
           if(k==='0'){log+='G';return Promise.resolve(42)}
           throw 2
         }});
         var dest=new Proxy(raw,{
           defineProperty(t,k,d){if(k!=='0'||!d.writable)throw 3;
             log+='D'; t[k]=d.value; return true},
           set(t,k,v,r){if(k!=='length'||r!==dest)throw 4;
             log+='S';t[k]=v;return true},
           get(t,k,r){if(k!=='then'||r!==dest)throw 5;
             log+='T';return undefined}
         });
         function C(n){if(n!==1)throw 6; log+='C';return dest}
         Array.fromAsync.call(C,items,v=>{log+='M';return v+1}).then(v=>{
           ok=v===dest && raw[0]===43 && raw.length===1 && log==='AILCGMDST'
         });
         log==='AILCG' && !ok",
    );
}

/// Rejection by a destination trap closes the iterator and waits
/// for the close result while preserving the original guest throw.
#[test]
fn rejected_trap_awaits_close() {
    check(
        "var ok=false, token={}, trace=0;
         var items={next(){return {value:2}},return(){
            trace=10*trace+2;
            return {then(r){trace=10*trace+3;r(0)}}
         }};
         items[Symbol.asyncIterator]=function(){return this};
         function C(){return new Proxy({},{
             defineProperty(t,k,d){trace=1;throw token}
         })}
         Array.fromAsync.call(C,items).then(null,e=>{ok=e===token&&trace===123});
         !ok && trace===0",
    );
}

/// Restoring an idle factory must preserve the captured next method and
/// the mapper's pending result without consulting the iterator again.
#[test]
fn restore_dormant_mapper() {
    check_parked(
        5,
        "let ok=false, trace='', release;
         const target={}, token={}, context={};
         const gate=new Promise(r=>{release=r});
         const source={
           [Symbol.asyncIterator](){return this},
           get next(){
             trace+='N';
             let first=true;
             return function(){
               if(this!==source)throw token;
               if(!first){trace+='D'; return {done:true}}
               first=false; trace+='V'; return {value:token}
             }
           }
         };
         function C(){
           trace+='C';
           Object.defineProperty(source,'next',{get(){throw token}});
           return target
         }
         Array.fromAsync.call(C,source,function(v,i){
           if(this!==context||v!==token||i!==0)throw token;
           trace+='M'; return gate
         },context).then(a=>{
           ok=a===target&&a[0]===token&&a.length===1&&trace==='NCVMRD'
         });
         Promise.resolve().then(()=>{trace+='R'; release(token)});
         !ok&&trace==='NCV'",
    );
}

/// `Array.fromAsync` boxes an array-like source once. Both inherited
/// accessors must observe the same object, including its negative zero.
#[test]
fn boxed_source_identity() {
    check_parked(
        2,
        "let ok=false, box;
         Object.defineProperty(Number.prototype,'length',{get(){box=this;return 1}});
         Object.defineProperty(Number.prototype,'0',{get(){return this}});
         Array.fromAsync(-0).then(a=>{ok=a[0]===box && Object.is(+box,-0)});
         !ok",
    );
}

/// A retained primitive wrapper can become both an element and a cyclic
/// source. Mapper writes must still be visible on the next job after restore.
#[test]
fn retained_primitive_cycle() {
    for literal in ["false", "Symbol('x')", "18446744073709551617n"] {
        let body = r#"
            let ok = false, box, log = "";
            const proto = Object.getPrototypeOf(item), target = {};
            Object.defineProperty(proto, "length", {get() {
                log += "L"; box = this; return 2;
            }});
            Object.defineProperty(proto, "0", {get() { log += "G"; return this }});
            function C(n) { if (n !== 2) throw 1; log += "C"; return target }
            Array.fromAsync.call(C, item, function(v, i) {
                if (this !== target || v !== box) throw 2;
                log += i;
                if (i === 0) box[1] = box;
                return v;
            }, target).then(a => {
                ok = log === "LCG01" && a === target && a.length === 2 &&
                    a[0] === box && a[1] === box && box[1] === box &&
                    box.valueOf() === item;
            });
            !ok && log === "LCG"
        "#;
        check_parked(5, &format!("const item = {literal}; {body}"));
    }
}

/// Without an iterator the source contributes individual UTF-16 units.
/// Neither a job nor a restore may reacquire a replacement iterator.
#[test]
fn parked_string_indices() {
    check_parked(
        4,
        r#"
        let ok = false;
        String.prototype[Symbol.iterator] = undefined;
        Array.fromAsync("\ud83d\ude00\ud800").then(a => {
            ok = a.length === 3 && a[0] === "\ud83d" &&
                a[1] === "\ude00" && a[2] === "\ud800";
        });
        String.prototype[Symbol.iterator] = function() { throw 1 };
        !ok
        "#,
    );
}

/// A throw from the captured `next` method rejects without closing.
/// Restore must preserve revocation even though the first step succeeded.
#[test]
fn revoked_next_does_not_close() {
    check_parked(
        2,
        "let ok=false, closed=false, n=0;
         const step=Proxy.revocable(()=>({done:++n>1}),{});
         const src={ [Symbol.asyncIterator](){return this}, next:step.proxy,
                     return(){closed=true;return {}} };
         Array.fromAsync(src).catch(e=>{ok=e instanceof TypeError && !closed});
         step.revoke(); !ok",
    );
}
