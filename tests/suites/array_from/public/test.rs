//! Observe Array factory operations through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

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
        let result = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Default factories preserve values and turn absent elements into
/// own undefined properties. Strings use their code point iterator.
#[test]
fn default_arrays() {
    check(
        "let s=Array.from('a🦭b'), a=Array.from({length:2,1:'x'});
         let n=Array.of(5);
         s.length===3 && s[1]==='🦭' && a.length===2 && Object.hasOwn(a,0)
          && a[0]===undefined && a[1]==='x' && n.length===1 && n[0]===5",
    );
}

/// The iterator method is saved before construction and called afterward.
/// The iterable path passes no length to the constructor.
#[test]
fn iterable_order() {
    check(
        "let trace=0, source={}, dest={}, nth=0, seen;
         function mark(x){trace=10*trace+x}
         let iterator={
            get next(){
                mark(4);
                return function(){
                    mark(5);
                    if (++nth===2) return { done: true };
                    return { value: seen }
                }
            }
         };
         function iter(){mark(3); seen=this; return iterator}
         Object.defineProperty(source,Symbol.iterator,{configurable:true,get:function(){mark(1);return iter}});
         function C(){
            if(arguments.length!==0) throw 1;
            mark(2);
            Object.defineProperty(source,Symbol.iterator,{value:7});
            return dest
         }
         let result=Array.from.call(C,source,function(v,i){
            mark(6);
            return this===dest && arguments.length===2 && i===0 && v===source
         }, dest);
         result===dest && result[0] && result.length===1 && trace===1234565",
    );
}

/// Array-like length is captured once. Later indexed reads observe
/// mutation. Creating each property bypasses inherited setters.
#[test]
fn indexed_order() {
    check(
        "let trace=0, obj={ 0: 3 }, size={valueOf(){trace=1;return 2.9}};
         obj.length=size; obj[Symbol.iterator]=null;
         let proto={set 0(v){throw 17}}, n;
         function C(k){
            trace=trace*10+2; n=k;
            obj.length=0;
            return Object.create(proto)
         }
         let a=Array.from.call(C,obj,function(v,i) {
             trace=trace*10+i+3;
             obj[1]=9;
             return v+i
         });
         n===2 && a.length===2 && a[0]===3 && a[1]===10 && trace===1234",
    );
}

/// Arrow functions and their bound forms cannot construct. A bound
/// ordinary constructor receives the length following its bound arguments.
#[test]
fn custom_of() {
    check(
        "let arrow=()=>{throw 1}, target={set length(n){this.count=n}};
         let a=Array.of.call(arrow.bind(null),3,4);
         let b=Array.from.call(arrow,[7]);
         function C(name,length){target[name]=length;return target}
         let c=Array.of.call(C.bind(null,'n'),11,12);
         Array.isArray(a) && a.length===2 && a[1]===4 && Array.isArray(b) && b[0]===7
           && c===target && c.n===2 && c[0]===11 && c[1]===12 && c.count===2",
    );
}

/// A non-callable mapper is rejected before looking up the iterator.
/// A mapper throw wins over an exception in the late-bound close method.
#[test]
fn mapper_exceptions() {
    check(
        "let n=0, marker={}, iter={next(){return { value: 1 }}};
         Object.defineProperty(iter,Symbol.iterator,{get(){n++; return function(){return this}}});
         let before=false;
         try { Array.from(iter, null) } catch(e){ before=n===0 && e instanceof TypeError }
         function map(){
            iter.return=function(){n++; throw 9};
            throw marker
         }
         try { Array.from(iter, map); false } catch(e){ before && n===2 && e===marker }",
    );
}

/// Failure to define an entry closes a live iterator. A throwing final
/// length setter runs only after the iterator has finished.
#[test]
fn definition_and_length() {
    check(
        "let iter={next(){return { value: 7 }}, return(){closed=true;throw 99}};
         iter[Symbol.iterator]=function(){return this};
         let closed=false,target={};
         Object.defineProperty(target,'0',{ value: 0 });
         function C(){return target}
         let failed=false;
         try { Array.from.call(C,iter) }
         catch(e){ failed=e instanceof TypeError && closed && target[0]===0 }
         target={set length(n){throw this}};
         iter.next=function(){return { done: true }};
         closed=false;
         try { Array.from.call(C,iter); false }
         catch(e){ failed && !closed && e===target }",
    );
}

/// Reentrant mappers retain their own input, index and result while
/// exhausting guest frames outside exception handlers on a 128 KiB stack.
#[test]
fn nested_mappers() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = String::from(
                "function f(n){
                let items=[2,3];
                let a=Array.from(items,function(x,i){
                    return i===0 && n>0 ? f(n-1) : x
                });
                return a[0]+a[1]
             }
             try { f(130) } catch(e) { 0 }",
            );
            let program =
                run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
            drop(source);
            let mut limited = policy.clone();
            limited.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(395.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The first observable accessor on a boxed primitive establishes
/// its identity. Later indexed reads see that object's mutations.
#[test]
fn observable_box() {
    check(
        "let seen;
         Object.defineProperty(Number.prototype,'length',{value:2,configurable:true});
         Object.defineProperty(Number.prototype,'0',{get:function(){
            'use strict'; this[1]=7;return this
         }});
         let first=Array.from(3);
         Object.defineProperty(Number.prototype,'length',{get:function(){
            'use strict'; seen=this; return 2
         }});
         let second=Array.from(3);
         first[0]!==seen && second[0]===seen && first[0].valueOf()===3
            && first[1]===7 && second[1]===7",
    );
}

/// The original Get, `DefineProperty` and Set operations preserve guest
/// order and receiver identity after public Reflect methods are replaced.
#[test]
fn proxy_factory() {
    check(
        "var log='', raw={}, src=new Proxy({}, {
           has(){throw 1},
           get(t,k,r){
             if(r!==src)throw 2;
             if(k===Symbol.iterator){log+='I';return null}
             if(k==='length'){log+='L';return 1}
             if(k==='0'){log+='G';return 42}
             throw 3
           }
         });
         var dest=new Proxy(raw,{
           defineProperty(t,k,d){
             if(k!=='0'||!d.writable||!d.configurable||!d.enumerable)throw 4;
             log+='D';t[k]=d.value;return true
           },
           set(t,k,v,r){if(k!=='length'||r!==dest)throw 5;
             log+='S';t[k]=v;return true}
         });
         function C(n){if(n!==1)throw 6;log+='C';return dest}
         function fail(){throw 7}
         Reflect.get=fail;Reflect.defineProperty=fail;Reflect.set=fail;
         var a=Array.from.call(C,src); var from=raw[0];
         var b=Array.of.call(C,20);
         a===dest && b===dest && from===42 && raw[0]===20
           && raw.length===1 && log==='ILCGDSCDS'",
    );
}

/// A strict definition failure closes an active iterator. The close
/// cannot replace either a thrown value or a rejected write error.
#[test]
fn proxy_definition_closes() {
    check(
        "var token={}, closed=0, s={
           next(){return {value:1}},return(){closed++;throw 9}
         }, bad=false;
         s[Symbol.iterator]=function(){return this};
         function C(){return new Proxy({},{
           defineProperty(){if(bad)throw token;return false}
         })}
         var seen=0;
         try{Array.from.call(C,s)}catch(e){if(e instanceof TypeError)seen++}
         bad=true;
         try{Array.from.call(C,s)}catch(e){if(e===token)seen++}
         seen===2 && closed===2",
    );
}

/// Typed destination elements perform numeric conversion before the
/// final strict length write. Its rejection leaves earlier writes visible.
#[test]
fn typed_destination() {
    check(
        "var target=new Uint8Array(1), err=false;
         function C(){return target}
         try{Array.of.call(C,298)}catch(e){err=e instanceof TypeError}
         err && target[0]===42",
    );
}
