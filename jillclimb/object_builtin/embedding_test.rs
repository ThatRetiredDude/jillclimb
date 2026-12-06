//! Observable native Object operations in separate interpreter realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource, Value, compile,
};

fn check(sources: &[&str]) {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let program = run(compile(&Local, source, options, &policy))
                .unwrap_or_else(|error| panic!("{error:?} compiling {source}"));
            for runtime_policy in [&policy, &Policy::permissive()] {
                let realm = Realm::from_template(&Local, runtime_policy, &template);
                let value = run(realm.execute(&program))
                    .unwrap_or_else(|error| panic!("{error:?} in {source}"));
                assert_eq!(value, Value::Boolean(true), "{source}");
            }
        }
    }
}

/// Descriptor collection observes earlier values before later getters run.
/// Only the second phase may leave earlier writes after a rejection.
#[test]
fn definitions() {
    check(&[
        "let attrs = { value: 9 };
         let o = Object.create(null, {
            x:attrs, get y(){attrs.value=3; return attrs}
         });
         Object.getPrototypeOf(o) === null && o.x === 9 && o.y === 3
            && !Object.getOwnPropertyDescriptor(o,'x').writable",
        "let target = {}, reason = {}, caught;
         try { Object.defineProperties(target, {
            first:{ value: 1 }, get bad(){throw reason}
         }) } catch(e) { caught = e }
         caught === reason && !Object.hasOwn(target,'first')",
        "let target = {}, caught=false;
         Object.defineProperty(target,'fixed',{ value: 1 });
         try { Object.defineProperties(target,{
            first:{ value: 2 }, fixed:{ value: 3 }, later:{ value: 4 }
         }) } catch(e) {caught=e.name==='TypeError'}
         caught && target.first===2 && target.fixed===1 && !Object.hasOwn(target,'later')",
    ]);
}

/// Getter effects can change later descriptors during enumeration.
/// Assignment invokes inherited setters before collecting the next source.
#[test]
fn property_order() {
    check(&[
        "let o = {
            get first() {
                Reflect.deleteProperty(this, 'deleted');
                Object.defineProperty(this, 'hidden', { enumerable: true });
                this.extra = 1;
                return Object.values({get nested(){return 5}})[0]
            },
            deleted: 3
         };
         Object.defineProperty(o, 'hidden', {value:7, configurable:true});
         let pairs=Object.entries(o);
         pairs.length===2 && pairs[0][0]==='first' && pairs[0][1]===5
            && pairs[1][0]==='hidden' && pairs[1][1]===7",
        "let trace='', later={}, sym=Symbol();
         let o=Object.create({set x(v){trace+='S'; later[sym]=v}});
         let source={get x(){trace+='G'; return 42}};
         Object.assign(o,source,null,later) === o && trace==='GS'
            && o[sym]===42 && !Object.hasOwn(o,'x')",
        "let reason={}, caught, dst={};
         try {Object.assign(dst,{a:1,get x(){throw reason}},{ y: 2 })}
         catch(e){caught=e}
         caught===reason && Object.keys(dst).length===1 && dst.a===1
            && Object.values({ z: 3 })[0]===3",
    ]);
}

/// The order of nullish checks is observable. Primitive integer keys
/// use the retained formatter, while object keys invoke guest conversion.
#[test]
fn conversions() {
    check(&[
        "let log='', k={toString(){log+='K'; return 'x'}};
         try { Object.hasOwn(null,k) } catch(e) { if(e.name==='TypeError') log+='A' }
         try { Object.prototype.hasOwnProperty.call(null,k) } catch(e) { if(e.name==='TypeError') log+='B' }
         log==='AKB'",
        "BigInt.prototype.toString = function(){throw 1};
         let k={}, n=-9007199254740993n, hint;
         k[Symbol.toPrimitive]=function(h){hint=h; return n};
         let target={};
         Object.defineProperty(target,k,{ value: 7 });
         hint==='string' && Object.hasOwn(target,n)
            && target['-9007199254740993']===7",
        "let object={};
         Object.defineProperty(object,Symbol.toStringTag,{
            get(){return this===object?'Test':'Wrong'}
         });
         object.toLocaleString() === '[object Test]'",
    ]);
}

/// Iterable consumers create own data properties, group by converted keys
/// and keep the first exception when iterator closing also throws.
#[test]
fn iterable_consumers() {
    check(&[
        "let trace='', key={toString(){trace+='k';return '__proto__'}};
         let entry={get 0(){trace+='0';return key},get 1(){trace+='1';return 9}};
         let obj=Object.fromEntries([['__proto__',1],entry]);
         trace==='01k' && Object.getPrototypeOf(obj)===Object.prototype && obj.__proto__===9",
        "let sym=Symbol();
         let groups=Object.groupBy([5,6,7],(v,i)=>i===1?sym:-0);
         Object.getPrototypeOf(groups)===null && groups[sym][0]===6
            && groups[0][0]===5 && groups[0][1]===7 && groups[0].length===2",
        "let reason={}, seen, closed=0;
         let seq={next(){return { value: 1 }},return(){closed+=1;throw 2}};
         seq[Symbol.iterator]=function(){return this};
         try{Object.groupBy(seq, function(){throw reason})}catch(e){seen=e}
         seen===reason && closed===1",
    ]);
}

/// Nested property lists use explicit guest frames and release in reverse
/// order. Their frame quota terminates outside the guest's catch handler.
#[test]
fn nested_getters() {
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let source = "let n=0, o={get x(){
                n+=1;
                try {return n < 64 ? Object.values(o)[0]+1 : 1}
                catch(e) {return 0}
            }}; Object.values(o)[0]";
            let policy = Policy::default();
            let mut quota = Policy::permissive();
            quota.set(Resource::Frames, Limit::Finite(8));
            for strict in [false, true] {
                let options = CompileOptions {
                    strict,
                    ..CompileOptions::default()
                };
                let program = run(compile(&Local, source, options, &policy)).unwrap();
                for runtime_policy in [&policy, &Policy::permissive()] {
                    let realm = Realm::new(&Local, runtime_policy);
                    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(64.0));
                }
                let limited = Realm::new(&Local, &quota);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
