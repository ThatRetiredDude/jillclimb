//! Exercise keyed collections through compilation and public realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    run(realm.execute(&program)).unwrap_or_else(|error| panic!("cannot execute {source}: {error}"))
}

/// One program works across independent realms. Cursors see deleted
/// and reinserted keys in their new position, even in a later evaluation.
#[test]
fn isolated_cursors() {
    let policy = Policy::default();
    let init =
        String::from("let m=new Map(); m.set(-0,3); m.set(1,4); let it=m.keys(); it.next().value");
    let code = run(compile(&Local, &init, CompileOptions::default(), &policy)).unwrap();
    drop(init);
    let first = Realm::new(&Local, &policy);
    let second = Realm::new(&Local, &policy);
    for realm in [&first, &second] {
        assert!(
            run(realm.execute(&code))
                .unwrap()
                .same_value(Value::Number(0.0))
        );
    }
    assert_eq!(
        eval(
            &first,
            "m.delete(1); m.set(2,5); m.set(1,6); it.next().value"
        ),
        Value::Number(2.0)
    );
    assert_eq!(eval(&first, "it.next().value"), Value::Number(1.0));
    assert_eq!(eval(&second, "it.next().value"), Value::Number(1.0));
    assert_eq!(eval(&second, "m.get(1)"), Value::Number(4.0));
    assert_eq!(eval(&first, "it.next().done"), Value::Boolean(true));
}

/// Iterators, intrinsic array constructors, map grouping and callback
/// mutation all use the same public execution loop.
#[test]
fn iterable_callbacks() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let set=new Set([1,2,2,3]);
        let m=new Map([[1,4]]);
        let groups=Map.groupBy(set, (v,i)=>i%2);
        set.forEach(x=>{ if(x===1)set.add(4); m.set(x,x*2) });
        m.get(4)+groups.get(0)[1]
    ";
    assert_eq!(eval(&realm, source), Value::Number(11.0));
}

/// Difference copies before calling keys. Union and symmetric difference
/// copy after reading next but before invoking it.
#[test]
fn set_copy_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        function exercise(method) {
            let a=new Set([1]), b={size:0,has(){},keys(){
                a.add(2);
                return {get next(){
                    a.add(3);
                    return ()=>{a.add(4);return { done: true }}
                }}
            }};
            let result=a[method](b);
            return a.has(4) && Array.from(result).join(',');
        }
        exercise('union')==='1,2,3' && exercise('symmetricDifference')==='1,2,3'
            && exercise('difference')==='1'
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Membership callbacks see entries from a copy for difference.
/// Intersection instead visits newly appended entries and skips deletions.
#[test]
fn set_membership_mutation() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        function exercise(method) {
            let a=new Set([1,2]), seen='';
            let b={size:2,keys(){throw 'keys'},has(x){
                seen+=x;
                if (x===1) {a.delete(2);a.add(3)}
                return x!==2;
            }};
            let result=a[method](b);
            return seen+'/'+Array.from(result).join(',');
        }
        exercise('difference')==='12/2' && exercise('intersection')==='13/1,3'
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Closing a nested keys iterator can mutate the receiver of a suspended
/// membership test. Difference keeps its copy and intersection visits live entries.
#[test]
fn nested_set_operations() {
    let source = "
        function check(method) {
            const set = new Set([1, 2]);
            let trace = '';
            const keys = {
                size: 0, has() { throw 'has'; },
                keys() {
                    trace += 'k';
                    return {
                        next() { trace += 'n'; return {value: 2}; },
                        return() {
                            trace += 'r';
                            set.delete(2);
                            set.add(3);
                            return {};
                        }
                    };
                }
            };
            const members = {
                size: 2, keys() { throw 'keys'; },
                has(x) {
                    trace += x;
                    return x === 1 && !set.isDisjointFrom(keys);
                }
            };
            const out = set[method](members);
            return out !== set && trace + '/' + Array.from(set) + '/' + Array.from(out);
        }
        check('difference') === '1knr2/1,3/2' &&
            check('intersection') === '1knr3/1,3/1'
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// `GetSetRecord` checks negativity after truncation. A size between -1
/// and 0 behaves as zero, while -1 triggers a `RangeError`.
#[test]
fn set_fractional_size() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let a=new Set([1]), b={size:-0.5,has(){throw 'has'},keys(){}};
        let small=a.isSubsetOf(b), rejected=false;
        b.size=-1;
        try {a.isSubsetOf(b)} catch(e) {rejected=e instanceof RangeError}
        small===false && rejected
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Weak collections accept ordinary objects and local symbols, and
/// throw for registered symbols when inserting.
#[test]
fn weak_keys() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let m=new WeakMap(); let s=new WeakSet();
        let k=Symbol('a'); let o={}; let threw=false;
        m.set(k,o); s.add(o);
        try { s.add(Symbol.for('b')) } catch (e) {threw=true}
        threw && s.has(m.get(k))
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Guest callbacks recurse on metered guest frames. Enabling only the
/// frame quota makes exhaustion uncatchable even inside a callback.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "
            let m=new Map();
            function insert(k){
                try {return k===0 ? 0 : 1+m.getOrInsertComputed(k-1,insert)}
                catch(e) {return 999}
            }
            m.getOrInsertComputed(128,insert)
        ";
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let trusted = Realm::new(&Local, &policy);
            assert_eq!(
                run(trusted.execute(&program)).unwrap(),
                Value::Number(128.0)
            );
            policy.set(Resource::Frames, Limit::Finite(4));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The constructor captures the adder before opening the iterator, reads
/// each pair in order and preserves an adder throw over a close throw.
#[test]
fn constructor_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace=0, marker={}, original=Map.prototype.set, caught=false;
        Map.prototype.set=function(k,v) {
            if(k!==marker || v!==2)throw null;
            trace=trace*10+5; throw marker;
        };
        let pair={
            get 0(){trace=trace*10+3;return marker},
            get 1(){trace=trace*10+4;return 2}
        };
        let seq={
            next(){trace=trace*10+2;return {value:pair}},
            return(){trace=trace*10+6;throw null}
        };
        seq[Symbol.iterator]=()=>{trace=1;Map.prototype.set=original;return seq};
        try{new Map(seq)}catch(e){caught=e===marker}
        caught && trace===123456
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Set predicates acquire and coerce all required methods in order. On a
/// short circuit, a primitive close result replaces the normal false.
#[test]
fn set_predicate_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace=0, rejected=false, a=new Set([1]);
        let b={
            get size(){trace=1;return {valueOf(){trace=trace*10+2;return 0}}},
            get has(){trace=trace*10+3;return ()=>true},
            get keys(){trace=trace*10+4;return ()=>({
                next(){trace=trace*10+5;return {value:1}},
                return(){trace=trace*10+6;return 0}
            })}
        };
        try{a.isDisjointFrom(b)}catch(e){rejected=e instanceof TypeError}
        trace===123456 && rejected
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Targets are objects or non-registered symbols. Invalid constructors,
/// borrowed methods, tokens and held aliases fail with `TypeError`.
#[test]
fn weak_identities_and_invalid_arguments() {
    let source = r"
        let o={}, s=Symbol(), registered=Symbol.for('weak');
        let w=new WeakRef(o), r=new FinalizationRegistry(()=>{});
        function invalid(f){try{f();return false;}catch(e){return e.name==='TypeError';}}
        w.deref()===o && new WeakRef(s).deref()===s
            && new WeakRef(Symbol.iterator).deref()===Symbol.iterator
            && WeakRef.prototype[Symbol.toStringTag]==='WeakRef'
            && FinalizationRegistry.prototype[Symbol.toStringTag]==='FinalizationRegistry'
            && WeakRef.length===1 && FinalizationRegistry.length===1
            && w.deref.length===0 && r.register.length===2 && r.unregister.length===1
            && invalid(()=>WeakRef(o)) && invalid(()=>new WeakRef(null))
            && invalid(()=>new WeakRef(registered)) && invalid(()=>w.deref.call(r))
            && invalid(()=>FinalizationRegistry(()=>{}))
            && invalid(()=>new FinalizationRegistry(o))
            && invalid(()=>r.register.call(w,o)) && invalid(()=>r.unregister.call(w,s))
            && invalid(()=>r.register.call(null,o)) && invalid(()=>r.unregister.call(s,s))
            && invalid(()=>r.register(o,o)) && invalid(()=>r.register(s,s))
            && invalid(()=>r.register(registered,5)) && invalid(()=>r.register(o,5,null))
            && invalid(()=>r.register(o,5,registered)) && invalid(()=>r.unregister(registered))
            && invalid(()=>r.unregister()) && !r.unregister(o);
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Unregistration removes all matches in this registry. A subsequent
/// registration with the same token belongs to a new group.
#[test]
fn reused_finalization_token_and_distinct_registries() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r"
        let o={}, s=Symbol(), calls=0, f=()=>{calls++};
        let a=new FinalizationRegistry(f), b=new FinalizationRegistry(f);
        a.register(o,0,s); a.register(s,1,s); b.register(o,2,s);
        a.register(o,3,o); a.register(o,4,Symbol.iterator);
        a.register(s,5); a.register(o,6,undefined);
        a.unregister(s) && !a.unregister(s) && b.unregister(s)
            && !b.unregister(o) && a.unregister(o) && !a.unregister(o)
            && a.register(o,7,s)===undefined && a.unregister(s)
            && !a.unregister(s) && a.unregister(Symbol.iterator)
            && !a.unregister(Symbol.iterator) && calls===0;
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

fn check_intercepted(source: &str) {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Entry reads preserve the receiver across a proxy prototype. Both reads
/// precede key conversion, even if the public Reflect method was replaced.
#[test]
fn inherited_entry() {
    check_intercepted(
        "
        let trace='', entry;
        let key={toString(){trace+='k';return '__proto__'}};
        let parent=new Proxy({}, {get(t,p,r){
            if(r!==entry) throw 'receiver';
            trace+=p;
            if(p==='0') {t.changed=7;return key}
            return t.changed;
        }});
        entry=Object.create(parent);
        Reflect.get=null;
        let o=Object.fromEntries([entry]);
        let m=new Map([entry]), w=new WeakMap([entry]);
        trace==='01k0101' && Object.getPrototypeOf(o)===Object.prototype
            && o.__proto__===7 && m.get(key)===7 && w.get(key)===7
    ",
    );
}

/// A throw from either indexed entry read closes the iterator once.
/// A second throw during close cannot replace the original reason.
#[test]
fn abrupt_entry() {
    check_intercepted(
        "
        function check(stop) {
            let trace='', reason={}, caught;
            let entry=new Proxy({}, {get(t,p){
                trace+=p; if(p===stop)throw reason;
            }});
            let seq={
                next(){return {value:entry}},
                return(){trace+='r';throw null}
            };
            seq[Symbol.iterator]=()=>seq;
            try {new Map(seq)} catch(e) {caught=e}
            return caught===reason && trace===(stop==='0'?'0r':'01r');
        }
        check('0') && check('1')
    ",
    );
}

/// The prototype trap sees the new collection when retrieving its adder.
/// Replacing the adder during iterator acquisition cannot affect insertion.
#[test]
fn inherited_adder() {
    check_intercepted(
        "
        let trace='', proto, receiver, add=Map.prototype.set;
        proto=new Proxy({}, {get(t,p,r){trace+=p;receiver=r;return add}});
        let ctor=new Proxy(function(){}, {get(t,p){trace+=p;return proto}});
        let seq={};
        seq[Symbol.iterator]=function(){
            trace+='i'; add=null;
            return [[1,2],[3,4]].values();
        };
        Reflect.get=null;
        let m=Reflect.construct(Map,[seq],ctor);
        trace==='prototypeseti' && receiver===m && Object.getPrototypeOf(m)===proto
            && Map.prototype.get.call(m,1)===2 && Map.prototype.get.call(m,3)===4
    ",
    );
}

/// Weak constructors validate their argument before reading the prototype.
/// With a valid argument the prototype trap runs once and its throw escapes.
#[test]
fn weak_constructor_order() {
    check_intercepted(
        "
        let seen = 0, marker = {};
        const ctor = new Proxy(function(){}, {
            get(t, k) {
                if (k !== 'prototype') throw 'unexpected';
                seen++;
                throw marker;
            }
        });
        function rejected(C, arg) {
            try { Reflect.construct(C, [arg], ctor); }
            catch (e) { return e instanceof TypeError; }
            return false;
        }
        function intercepted(C, arg) {
            try { Reflect.construct(C, [arg], ctor); }
            catch (e) { return e === marker; }
            return false;
        }
        rejected(FinalizationRegistry, undefined) && rejected(FinalizationRegistry, {}) &&
            rejected(WeakRef, 100n) && seen === 0 &&
            intercepted(FinalizationRegistry, () => {}) && seen === 1 &&
            intercepted(WeakRef, {}) && seen === 2
    ",
    );
}

/// An object prototype survives revocation during the trap. Primitive
/// results require a live constructor realm, including for weak targets.
#[test]
fn prototype_revocation() {
    check_intercepted(
        "
        function check(C,args,proto) {
            let count=0;
            let pair=Proxy.revocable(function(){}, {get(t,k){
                if(k!=='prototype') throw 'unexpected';
                count++; pair.revoke(); return proto;
            }});
            try {
                let x=Reflect.construct(C,args,pair.proxy);
                return count===1 && proto!==null && Object.getPrototypeOf(x)===proto;
            } catch(e) {return count===1 && proto===null && e instanceof TypeError}
        }
        function both(C,args){return check(C,args,{}) && check(C,args,null)}
        both(Map,[]) && both(Set,[]) && both(WeakMap,[]) && both(WeakSet,[])
            && both(WeakRef,[{}]) && both(FinalizationRegistry,[()=>{}])
    ",
    );
}

/// A set-like operand can intercept all three lookups. Size conversion
/// precedes method reads, including when the size shortcut applies.
#[test]
fn set_record_order() {
    check_intercepted(
        "
        let trace='', size=0;
        let other=Object.create(new Proxy({}, {get(t,p,r){
            if(r!==other) throw 'receiver';
            trace+=p;
            if(p==='size') return {valueOf(){trace+='v';return size}};
            return function(k){trace+='c';return this===other && k===1};
        }}));
        let a=new Set([1]);
        let short=!a.isSubsetOf(other);
        size=1;
        short && a.isSubsetOf(other) && trace==='sizevhaskeyssizevhaskeysc'
    ",
    );
}

/// Integer-indexed entry reads take a fresh view after the first getter.
/// Invalid indices hide inherited properties and negative zero is kept.
#[test]
fn typed_entries() {
    check_intercepted(
        "
        let short=new Uint8Array([5]), pair=new Uint16Array([400,500]);
        let child=Object.create(pair);
        Object.setPrototypeOf(short,{ 1: 99 });
        Object.defineProperty(child,'0',{get(){pair[1]=65535;return 9}});
        let floats=new Float64Array([NaN,-0]);
        let ints=new BigInt64Array([1n,-2n]);
        let m=new Map([short,pair,child,floats,ints]);
        let o=Object.fromEntries([ints,short]);
        m.has(5) && m.get(5)===undefined && m.get(400)===500
            && m.get(9)===65535 && Object.is(m.get(NaN),-0)
            && m.get(1n)===-2n && o[1]===-2n && Object.hasOwn(o,5)
    ",
    );
}

/// On an empty iterator, `Map.groupBy` creates an intrinsic map without
/// reading the receiver, the finished value or the iterator's return method.
#[test]
fn empty_group_ignores_species() {
    check_intercepted(
        "
        let calls=0;
        function unexpected(){throw 'unexpected'}
        let receiver=new Proxy(function(){}, {get:unexpected, construct:unexpected});
        let empty={
            [Symbol.iterator](){return this},
            next(){calls++; return {done:true, get value(){unexpected()}}},
            get return(){unexpected()}
        };
        let map=Map.groupBy.call(receiver,empty,unexpected);
        calls===1 && Object.getPrototypeOf(map)===Map.prototype && map.size===0
            && Object.getOwnPropertyDescriptor(Map,Symbol.species).get.call(receiver)===receiver
            && Object.getOwnPropertyDescriptor(Set,Symbol.species).get.call(receiver)===receiver
    ",
    );
}

/// A stored undefined value is a hit but still requires a callable callback.
/// An insertion during a miss is overwritten at the same canonical key.
#[test]
fn computed_insertion_rechecks_key() {
    check_intercepted(
        "
        function check(map,key,expected) {
            map.set(key,undefined);
            let calls=0, rejected=false;
            function compute(k) {
                'use strict';
                if(this!==undefined || !Object.is(k,expected)) throw 'arguments';
                calls++; map.set(k,1); return 2;
            }
            try {map.getOrInsertComputed(key,{})} catch(e) {rejected=e instanceof TypeError}
            return rejected && map.getOrInsertComputed(key,compute)===undefined && calls===0
                && map.delete(key) && map.getOrInsertComputed(key,compute)===2
                && calls===1 && map.get(expected)===2;
        }
        let map=new Map(), symbol=Symbol();
        check(map,-0,0) && map.size===1 && check(new WeakMap(),symbol,symbol)
    ",
    );
}

/// Constructors propagate the original prototype lookup error. Collection
/// constructors also reject failed or non-callable adders before iteration.
#[test]
fn abrupt_constructor_lookup() {
    check_intercepted(
        "
        let marker={}, opened=0;
        let items={get [Symbol.iterator](){opened++; throw 'iterator'}};
        let target=new Proxy(function(){}, {get(t,k){
            if(k!=='prototype') throw k;
            throw marker;
        }});
        function prototypeThrows(C,arg) {
            try {Reflect.construct(C,[arg],target)} catch(e) {return e===marker}
            return false;
        }
        function check(C,name) {
            function Derived(){}
            let reads=0;
            Object.defineProperty(Derived.prototype,name,{get(){
                reads++;
                if(reads===1) throw marker;
                return reads===2 ? 0 : {};
            }});
            Reflect.construct(C,[null],Derived);
            for(let i=1;i<=3;i++) {
                try {Reflect.construct(C,[items],Derived); return false}
                catch(e) {
                    if(reads!==i || (i===1 ? e!==marker : !(e instanceof TypeError))) return false;
                }
            }
            return prototypeThrows(C,items);
        }
        check(Map,'set') && check(WeakMap,'set') && check(Set,'add') && check(WeakSet,'add')
            && prototypeThrows(WeakRef,{}) && prototypeThrows(FinalizationRegistry,()=>{})
            && opened===0
    ",
    );
}

/// Size coercion must complete before either method is obtained, even
/// for an empty receiver whose subset predicate needs no membership calls.
#[test]
fn abrupt_set_size() {
    check_intercepted(
        "
        let set=new Set(), reads='', size;
        let other={
            size:{valueOf(){reads+='s'; return size}},
            get has(){reads+='h'; return ()=>{throw 'has'}},
            get keys(){reads+='k'; return ()=>{throw 'keys'}}
        };
        function rejected(value) {
            size=value;
            try {set.isSubsetOf(other)} catch(e) {return e instanceof TypeError}
            return false;
        }
        let invalid=rejected(0n) && rejected(Symbol());
        size=0;
        invalid && set.isSubsetOf(other) && reads==='ssshk'
    ",
    );
}

/// Proxy callbacks can construct nested collections on a small native
/// stack. Guest handlers cannot intercept the configured frame limit.
#[test]
fn nested_proxy_entries() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "
                let count=0;
                let entry=new Proxy({}, {get(t,k) {
                    if(k==='0') return 'x';
                    count++;
                    try {return count===80 ? 1 : 1+new Map([entry]).get('x')}
                    catch(e){return 0}
                }});
                try {new Map([entry]).get('x')} catch(e){0}
            ";
            let defaults = Policy::default();
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &defaults,
            ))
            .unwrap();
            for mut policy in [defaults, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(80.0));
                policy.set(Resource::Frames, Limit::Finite(25));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A computed insertion updates a callback-created entry in place.
/// Deleting it before return instead appends a new entry after its neighbor.
#[test]
fn computed_insertion_order() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            "
            function first(remove) {
                const map = new Map();
                const values = map.values();
                map.getOrInsertComputed(1, key => {
                    map.set(key, 1);
                    map.set(2, 2);
                    if (remove) map.delete(key);
                    return 3;
                });
                return values.next().value;
            }
            first(false) === 3 && first(true) === 2
            "
        ),
        Value::Boolean(true)
    );
}

/// Constructors and borrowed methods create fresh intrinsic errors with
/// own messages, without consulting public constructors or rejected inputs.
#[test]
fn collection_diagnostics_use_intrinsics() {
    check_intercepted(
        "
        const proto = TypeError.prototype;
        function poison() { throw 47; }
        Object.defineProperty(globalThis, 'TypeError', {get: poison});
        Object.defineProperty(proto, 'message', {get: poison, set: poison});
        const traps = {get: poison, getPrototypeOf: poison};
        let previous;
        function check(action, expected) {
            try { action(); } catch (e) {
                const own = Object.getOwnPropertyDescriptor(e, 'message');
                if (e === previous || Object.getPrototypeOf(e) !== proto ||
                    !own || own.enumerable || !own.configurable || !own.writable ||
                    own.value !== expected) throw 52;
                previous = e;
                return;
            }
            throw 53;
        }
        for (const C of [Map, Set, WeakMap, WeakSet]) {
            const fake = new Proxy(new C(), traps);
            const expected = 'object does not contain required internal slot `' + C.name + '`';
            check(() => C(fake), 'cannot call `' + C.name + '` constructor without new');
            check(() => C.prototype.has.call(fake, fake), expected);
            check(() => C.prototype.delete.call(null, fake), expected);
        }
        const map = new Map(), set = new Set();
        const poisonObject = new Proxy({}, traps);
        check(() => Set.prototype.union.call(map, poisonObject),
              'object does not contain required internal slot `Set`');
        for (const c of [map, set]) {
            check(() => c.forEach(poisonObject),
                  'method `' + c.constructor.name + '.prototype.forEach` called with non-callable callback function');
        }
        const next = map.keys().next;
        for (const invalid of [undefined, poisonObject, set.values()]) {
            check(() => next.call(invalid), 'incompatible collection iterator receiver');
        }
        true
        ",
    );
}

/// Reject the receiver, weak key and callback in that order, even on
/// a hit. A revoked callable throws only if a missing key demands a call.
#[test]
fn computed_insertion_validation_order() {
    check_intercepted(
        "
        const map = new Map(), weak = new WeakMap();
        const key = {};
        map.set(-0, 11); weak.set(key, 12);
        function reason(action) {
            try { action(); } catch (e) {
                if (e instanceof TypeError) return e.message;
                throw e;
            }
            throw 1;
        }
        const bad = new Proxy({}, {get() { throw 2; }});
        const rejected = WeakMap.prototype.getOrInsertComputed;
        let ok = reason(() => rejected.call(map, 0, bad)) ===
                 'object does not contain required internal slot `WeakMap`';
        ok = ok && reason(() => weak.getOrInsertComputed(Symbol.for('x'), bad)) ===
                   'weak collections require an object or an unregistered symbol';
        ok = ok && reason(() => weak.getOrInsertComputed(key, bad)) ===
                   'method `WeakMap.prototype.getOrInsertComputed` called with non-callable callback function';
        ok = ok && reason(() => map.getOrInsertComputed(0, bad)) ===
                   'method `Map.prototype.getOrInsertComputed` called with non-callable callback function';
        const callable = Proxy.revocable(() => 3, {});
        callable.revoke();
        ok = ok && map.getOrInsertComputed(0, callable.proxy) === 11 &&
                   weak.getOrInsertComputed(key, callable.proxy) === 12;
        reason(() => map.getOrInsertComputed(key, callable.proxy));
        try {
            weak.getOrInsertComputed(map, () => { throw key; });
            ok = false;
        } catch (e) { ok = ok && e === key; }
        ok && map.size === 1 && !weak.has(map)
        ",
    );
}
