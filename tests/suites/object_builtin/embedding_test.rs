//! Observable native Object operations in separate interpreter realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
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
        "let seen='', a=[0,1,2], len={valueOf(){seen+='v';return 2}};
         Object.defineProperties(a,{
            length:{ value:len },
            get done(){seen+='d';return { value:true }}
         });
         seen==='dvv' && a.length===2 && a.done && !(2 in a)",
        "let chars=Object.preventExtensions(new String('x'));
         Object.defineProperties(chars,{0:{ value:'x' },length:{ value:1 }});
         let cause;
         try {Object.defineProperties(chars,{0:{ value:'z' }})}catch(e){cause=e}
         cause instanceof TypeError && chars[0]==='x'",
    ]);
}

/// A getter can perform a direct descriptor query on its own receiver while
/// entries are staged. Nested results keep aliases and never invoke the getter.
#[test]
fn nested_descriptors_during_entries() {
    check(&[r#"
        const symbol = Symbol(), value = {}, source = {
            get first() {
                const names = Reflect.ownKeys(this);
                const all = Object.getOwnPropertyDescriptors(this);
                if (names.length !== 3 || names[2] !== symbol || all[symbol].value !== value ||
                    typeof all.first.get !== 'function' || all.next.value !== 4) throw 1;
                this.next = value;
                this.extra = 8;
                return all;
            },
            next: 4, [symbol]: value
        };
        const entries = Object.entries(source);
        entries.length === 2 && entries[0][0] === 'first' && entries[1][0] === 'next' &&
            entries[0][1].next.value === 4 && entries[1][1] === value && source.extra === 8
    "#]);
}

/// Boxed strings merge virtual UTF-16 indices with ordinary own keys.
/// A setter-only entry contributes undefined without invoking the setter.
#[test]
fn string_wrapper_entries() {
    check(&[r#"
        const text = new String('\uD800\uDC00');
        const tag = Symbol(), setter = v => { throw v };
        text[3] = 8;
        text['03'] = 9;
        text[tag] = text;
        Object.defineProperty(text, 'write', {set: setter, enumerable: true});
        const all = Object.getOwnPropertyDescriptors(text);
        const names = Object.getOwnPropertyNames(text);
        const entries = Object.entries(text);
        names.join() === '0,1,3,length,03,write' && all[tag].value === text &&
            all.write.set === setter && all.write.get === undefined &&
            all.length.value === 2 && !all.length.enumerable &&
            entries.length === 5 && entries[0][1] === '\uD800' &&
            entries[1][1] === '\uDC00' && entries[2][1] === 8 &&
            entries[3][1] === 9 && entries[4][0] === 'write' && entries[4][1] === undefined
    "#]);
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

/// Numeric names remain visible to inherited traps, virtual string
/// properties and indexed accessor writes.
#[test]
fn numeric_names() {
    check(&[
        "let seen, fn=()=>1, p=new Proxy({}, {
             getOwnPropertyDescriptor(t,k){ seen=k; return { configurable:true, get:fn } }
         });
         let child=Object.create(p);
         !Object.hasOwn(child,523901) && child.__lookupGetter__(523901)===fn
            && typeof seen==='string' && Number(seen)===523901",
        "let letters='a'.repeat(500), key={ [Symbol.toPrimitive](){return 468} };
         Object.hasOwn(letters,key) && Object.getOwnPropertyDescriptor(letters,key).value==='a'
            && letters.propertyIsEnumerable(key)",
        "let arr=[], fn=()=>42;
         arr.__defineGetter__(234567, fn);
         arr.length===234568 && arr.__lookupGetter__(234567)===fn && arr[234567]===42",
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

/// `AddEntriesFromIterable` closes only after obtaining an entry. A throwing
/// return getter cannot replace an error reading or converting that entry.
#[test]
fn from_entries_close_boundary() {
    check(&["function failsAt(stage) {
            let reason = {}, closed = 0, steps = 0;
            function visit(name) { if (name === stage) throw reason }
            let entry = {
                get 0() { visit('key'); return {toString() { visit('convert') }} },
                get 1() { visit('item'); return 1 }
            };
            let iter = {
                [Symbol.iterator]() { return this },
                get next() {
                    visit('lookup');
                    return function() {
                        if (++steps > 1) return { done: true };
                        visit('step');
                        return {get done() { visit('done'); return false },
                                get value() { visit('value'); return entry }};
                    }
                },
                get return() { closed++; throw 42 }
            };
            try { Object.fromEntries(iter) }
            catch (e) { if (e === reason) return closed }
         }
         failsAt('lookup') === 0 && failsAt('step') === 0 &&
         failsAt('done') === 0 && failsAt('value') === 0 &&
         failsAt('key') === 1 && failsAt('item') === 1 && failsAt('convert') === 1"]);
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

/// Names and symbols use the trap's order without reading descriptors.
/// Entries test the current descriptor before each Get, even after deletion.
#[test]
fn intercepted_enumeration() {
    check(&[
        "let k=Symbol(), trace='', t={a:1, b:2}, desc=Reflect.getOwnPropertyDescriptor;
         t[k]=3;
         let p=new Proxy(t,{
            ownKeys(){trace+='K';return [k,'b','a','x']},
            getOwnPropertyDescriptor(t,key){trace+=key===k?'S':key;return desc(t,key)},
            get(t,key,r){
                if(r!==p) throw 0;
                trace+='G';Reflect.deleteProperty(t,'a');return t[key];
            }
         });
         Reflect.ownKeys=Reflect.get=Reflect.getOwnPropertyDescriptor=function(){throw 1};
         let names=Object.getOwnPropertyNames(p), syms=Object.getOwnPropertySymbols(p);
         let d=Object.getOwnPropertyDescriptors(p), keys=Object.keys(p), pairs=Object.entries(p);
         names.length===3 && names[0]==='b' && names[1]==='a' && names[2]==='x'
            && syms.length===1 && syms[0]===k
            && d[k].value===3 && d.a.value===1 && !Object.hasOwn(d,'x')
            && keys.length===2 && keys[0]==='b' && keys[1]==='a'
            && pairs.length===1 && pairs[0][1]===2
            && trace==='KKKSbaxKbaxKbGax'",
        "let log='', inner=new Proxy({x: 2},{ownKeys(){log+='i';return ['x']}});
         let outer=new Proxy(inner,{ownKeys(){log+='o';return ['y','x']}});
         Object.values(outer)[0]===2 && log==='oi'",
    ]);
}

/// Duplicate detection follows list creation. Invalid element types and
/// omitted mandatory keys stop the operation before any value reads.
#[test]
fn intercepted_key_checks() {
    check(&[
        "let why={}, caught, p=new Proxy({},{
            ownKeys(){return {length:3, 0:'a', 1:'a', get 2(){throw why}}}
         });
         try{Object.keys(p)}catch(e){caught=e}
         caught===why",
        "let caught, reads=0, p=new Proxy({},{
            ownKeys(){return {length:2, 0:1, get 1(){reads++;return 'x'}}}
         });
         try{Object.values(p)}catch(e){caught=e}
         caught instanceof TypeError && reads===0",
        "let t={}, count=0, k=Symbol(), trap={ownKeys(){return [k,k]}};
         let p=new Proxy(t,trap);
         try{Object.keys(p)}catch(e){if(e instanceof TypeError)count++}
         Object.defineProperty(t,'hidden',{value:7});
         trap.ownKeys=function(){return []};
         try{Object.getOwnPropertySymbols(p)}catch(e){if(e instanceof TypeError)count++}
         trap.ownKeys=function(){return ['hidden','extra']};
         Object.preventExtensions(t);
         try{Object.values(p)}catch(e){if(e instanceof TypeError)count++}
         count===3",
    ]);
}

/// Bulk definitions convert a live source list before touching the
/// destination. Later changes cannot retroactively edit converted fields.
#[test]
fn intercepted_definitions() {
    check(&[
        "let k=Symbol(), trace='', attrs={value: 1}, t={x:1,deleted:2};
         t[k]=3;
         let props=new Proxy(t,{
            ownKeys(){trace+='K';return ['x','deleted',k]},
            getOwnPropertyDescriptor(t,p){trace+='D';return Reflect.getOwnPropertyDescriptor(t,p)},
            get(t,p,r){
                if(r!==props)throw 1;
                trace+='G';
                if(p===k)attrs.value=2;
                Reflect.deleteProperty(t,'deleted');
                return attrs;
            }
         });
         let dest={}, proxy=new Proxy(dest,{
            defineProperty(t,p,d){trace+='W';return Reflect.defineProperty(t,p,d)}
         });
         Object.defineProperties(proxy,props)===proxy && trace==='KDGDDGWW'
            && dest.x===1 && dest[k]===2 && !Object.hasOwn(dest,'deleted')",
        "let reason={}, seen, writes=0, t=new Proxy({},{
            defineProperty(){writes++;return true}
         });
         let props=new Proxy({first:{value: 1}, get last(){throw reason}},{});
         try{Object.defineProperties(t,props)}catch(e){seen=e}
         seen===reason && writes===0",
        "let proto={}, sym=Symbol(), fields={};
         fields[sym]=new Proxy({value: 6},{});
         let o=Object.create(proto,new Proxy(fields,{}));
         Object.getPrototypeOf(o)===proto && o[sym]===6 && !o.propertyIsEnumerable(sym)",
    ]);
}

/// Seal does not request a live descriptor. Freeze reads it before
/// writing and never inherits fields for its internally generated update.
#[test]
fn intercepted_integrity() {
    check(&[
        "let log='', t={x: 1}, p=new Proxy(t,{
            preventExtensions(t){log+='p';return Reflect.preventExtensions(t)},
            isExtensible(t){log+='i';return Reflect.isExtensible(t)},
            ownKeys(t){log+='k';return Reflect.ownKeys(t)},
            getOwnPropertyDescriptor(t,k){log+='g';return Reflect.getOwnPropertyDescriptor(t,k)},
            defineProperty(t,k,d){
                log+=Object.hasOwn(d,'writable')?'f':'s';
                return Reflect.defineProperty(t,k,d);
            }
         });
         Object.seal(p)===p && Object.freeze(p)===p && Object.isFrozen(p)
            && log==='pkspkgfikg' && !Reflect.set(t,'x',2)",
        "let t={get x(){throw 1}}, p=new Proxy(t,{});
         Object.defineProperty(Object.prototype,'writable',{configurable:true,get(){throw 2}});
         let frozen=Object.freeze(p)===p && Object.isFrozen(t);
         Reflect.deleteProperty(Object.prototype,'writable') && frozen",
        "let log='', p=new Proxy({},{
            preventExtensions(){log+='P';return false}, ownKeys(){throw 1}
         });
         try{Object.seal(p)}catch(e){if(e instanceof TypeError)log+='T'}
         log==='PT' && Object.isExtensible(p)",
    ]);
}

/// Prototype traversal may revisit a stateful proxy. `GetV` preserves
/// a primitive receiver, while tags select the array fallback before Get.
#[test]
fn intercepted_prototypes() {
    check(&[
        "let calls=0, parent={get x(){return 7}}, p=new Proxy({},{
            getPrototypeOf(){calls++;return calls<3?p:parent}
         });
         let found=Object.prototype.isPrototypeOf.call(parent,p);
         let get=Object.prototype.__lookupGetter__.call(p,'x');
         found && calls===4 && get===Object.getOwnPropertyDescriptor(parent,'x').get",
        "let v, p=new Proxy({},{
            get(t,k,r){v=r;return function(){'use strict'; return this}}
         });
         Reflect.deleteProperty(Number.prototype,'toString');
         Object.setPrototypeOf(Number.prototype,p);
         Object.prototype.toLocaleString.call(2)===2 && v===2",
        "let pair=Proxy.revocable([],{
            get(t,key){if(key!==Symbol.toStringTag)throw 0;pair.revoke()}
         });
         let tag=Object.prototype.toString.call(pair.proxy), err;
         try{Object.prototype.toString.call(pair.proxy)}catch(e){err=e}
         tag==='[object Array]' && err instanceof TypeError",
    ]);
}

/// Reentrant key getters keep separate lists on guest frames. A lowered
/// frame limit remains terminal even inside a try statement.
#[test]
fn intercepted_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n=0, p=new Proxy({},{
                ownKeys(){return {length:1, get 0(){
                    n++;
                    try {if(n<32)Object.getOwnPropertyNames(p)}catch(e){return 'caught'}
                    return 'x'
                }}}
            }); Object.getOwnPropertyNames(p)[0]==='x' && n===32";
            check(&[
                source,
                "let n=0, count=0, t={}, p=new Proxy(t,{
                    defineProperty(obj,k,d) {
                       count++;
                       return Reflect.defineProperty(obj,k,d);
                    }
                 });
                 let attrs={get key(){
                    n++;
                    if (n<64) Object.defineProperties(n%2?t:p,attrs);
                    return { value:1 };
                 }};
                 Object.defineProperties(p,attrs)===p && t.key===1 && n===64 && count===32",
            ]);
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

/// A strict grouping callback receives `undefined` as `this` and two arguments.
/// Both consumers build their arrays with own data properties.
#[test]
fn grouping_bypasses_inherited_setters() {
    check(&["let trace='', calls=0;
         function group(v,i) {
             'use strict';
             if (this!==undefined || arguments.length!==2) throw 1;
             trace+=v+':'+i+' ';
             return 0;
         }
         Object.defineProperty(Array.prototype, '1', {set(){calls++}});
         let a=Map.groupBy([3,4],group).get(0), b=Object.groupBy([3,4],group)[0];
         trace==='3:0 4:1 3:0 4:1 ' && calls===0
             && Object.hasOwn(a,1) && a[1]===4 && Object.hasOwn(b,1) && b[1]===4"]);
}

/// A failed iterator step propagates directly. A failed entry read or
/// mapper closes the iterator and preserves the original exception.
#[test]
fn iterator_step_and_consumer_errors() {
    check(&["let reason={}, reads=0;
         function fail(){throw reason}
         function probe(consume,step,expected) {
             reads=0;
             let n=0, seq={
                 [Symbol.iterator](){return this},
                 next(){return n++===0 ? step() : {done:true}},
                 get return(){reads++; throw 2}
             };
             try { consume(seq, fail) } catch(e) { return n===1 && e===reason && reads===expected }
             return false;
         }
         probe(Object.fromEntries, fail, 0)
             && probe(Object.fromEntries, ()=>({get done(){throw reason}}), 0)
             && probe(Object.fromEntries, ()=>({get value(){throw reason}}), 0)
             && probe(Object.fromEntries, ()=>({value:{get 0(){throw reason}}}), 1)
             && probe(Object.fromEntries, ()=>({value:{get 1(){throw reason}}}), 1)
             && probe(Map.groupBy, ()=>({value:1}), 1)
             && probe(Object.groupBy, ()=>({value:1}), 1)"]);
}
