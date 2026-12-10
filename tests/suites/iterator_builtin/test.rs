//! Exercise Iterator methods through the public compiler and interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// The iterator constructor is abstract. Its original getter retains
/// the constructor even if the global binding is replaced.
#[test]
fn constructor() {
    check(
        r#"
        let count = 0;
        try { Iterator(); } catch(e) { if(e instanceof TypeError) count++; }
        try { new Iterator(); } catch(e) { if(e instanceof TypeError) count++; }
        function Target() {}
        const obj = Reflect.construct(Iterator, [], Target);
        Target.prototype = 9;
        const alt = Reflect.construct(Iterator, [], Target);
        const C = Iterator, p = C.prototype;
        Iterator = 0;
        count === 2 && obj.constructor === Target && alt.constructor === C &&
            Object.getPrototypeOf(alt) === p && alt[Symbol.toStringTag] === 'Iterator';
    "#,
    );
}

/// The original proxy receives a single protected prototype read. Only
/// a primitive result needs a realm check after the trap revokes itself.
#[test]
fn constructor_realm_after_reentry() {
    check(
        r#"
        const original = Iterator, proto = {}, marker = {};
        let calls = 0, caught = 0;
        Reflect.get = () => { throw 3 };
        function target(mode) {
            const pair = Proxy.revocable(function() {}, {
                get(t, k, receiver) {
                    if (receiver !== pair.proxy || k !== 'prototype') throw 4;
                    calls++;
                    pair.revoke();
                    if (mode === 0) return proto;
                    if (mode === 1) return null;
                    throw marker;
                }
            });
            return pair.proxy;
        }
        const a = Reflect.construct(original, [], target(0));
        try { Reflect.construct(original, [], target(1)); }
        catch (e) { if (e instanceof TypeError) caught++; }
        try { Reflect.construct(original, [], target(2)); }
        catch (e) { if (e === marker) caught++; }
        calls === 3 && caught === 2 && Object.getPrototypeOf(a) === proto
    "#,
    );
}

/// The constructor and tag setters bypass inherited descriptors, respect
/// existing own properties and reject changes to the iterator prototype.
#[test]
fn prototype_accessors() {
    check(
        r#"
        const p = Iterator.prototype;
        const tag = Symbol.toStringTag;
        let n = 0;
        for (const k of ['constructor', tag]) {
            const d = Object.getOwnPropertyDescriptor(p, k);
            const i = Object.create(p);
            i[k] = 7;
            const own = Object.getOwnPropertyDescriptor(i,k);
            if (own.value===7 && own.writable && own.configurable && own.enumerable) n++;
            const a = {set [k](v) { if (v===9 && this===a) n++; }};
            if (d.set.call(a, 9) !== undefined) throw 1;
            const b = Object.create(a);
            d.set.call(b, 9);
            if (b[k] === 9) n++;
            try { d.set.call(p, 1); } catch(e) { if(e instanceof TypeError)n++; }
            try { d.set.call(8, 1); } catch(e) { if(e instanceof TypeError)n++; }
            const c = {};
            Object.defineProperty(c,k,{value:0});
            try { d.set.call(c, 1); } catch(e) { if(e instanceof TypeError)n++; }
        }
        n === 12;
    "#,
    );
}

/// Explicit disposal calls return once with the original receiver and
/// no arguments. A primitive result or absent method is allowed.
#[test]
fn disposal() {
    check(
        r#"
        const dispose = Iterator.prototype[Symbol.dispose];
        let log = 0;
        const i = {get return(){
            if(this===i) log=1;
            return function(){if(this===i && !arguments.length) log=log*10+2;return 8;};
        }};
        const v = dispose.call(i,9);
        try {dispose.call({return:1});} catch(e) {if(e instanceof TypeError)log=log*10+3;}
        try {dispose.call(undefined);} catch(e) {if(e instanceof TypeError)log=log*10+4;}
        v===undefined && dispose.call({return:null})===undefined && log===1234;
    "#,
    );
}

/// Value and index are the only two arguments to a predicate. Reductions
/// distinguish a missing initial value from an explicit undefined.
#[test]
fn callback_arguments() {
    check(
        r#"
        const p = Iterator.prototype;
        const a = [1,2,3];
        let sum = 0, empty = false;
        const outcome = a.values().forEach(function(v,k){
            'use strict';
            if(this!==undefined || arguments.length!==2 || k+1!==v)throw 1;
            sum += v;
        });
        function reduce(prev,v,k) {
            'use strict';
            if(this!==undefined || arguments.length!==3 || k+1!==v)throw 2;
            return prev===undefined ? 10*v : prev+v;
        }
        try { [].values().reduce(reduce); } catch(e){empty=e instanceof TypeError;}
        sum===6 && outcome===undefined && empty &&
            a.values().reduce(reduce)===6 && a.values().reduce(reduce,undefined)===15 &&
            a.values().some(v=>v===3) && a.values().every(v=>v>0) &&
            a.values().find(v=>v>1)===2 && [].values().find(v=>v)===undefined &&
            [].values().every(v=>false) && ![].values().some(v=>true);
    "#,
    );
}

/// Consumer exceptions close once, retaining the original error. Errors
/// thrown by the iterator itself propagate without calling return.
#[test]
fn close_order() {
    check(
        r#"
        const p = Iterator.prototype;
        let reads = 0, closes = 0, original = {}, closeError = {}, valid = 0;
        const i = {
            get next(){reads++; return function(){return {value:1}};},
            get return(){closes++; throw closeError;}
        };
        for (const k of ['some','every','find','reduce','forEach']) {
            try {p[k].call(i, 1);} catch(e){if(e instanceof TypeError)valid++;}
        }
        if (closes!==5 || reads!==0) throw 2;
        try {p.some.call(i,()=>true);} catch(e){if(e===closeError)valid++;}
        try {p.find.call(i,()=>{throw original;});} catch(e){if(e===original)valid++;}
        const bad = { next(){throw original;}, get return(){throw closeError;} };
        try {p.every.call(bad,()=>false);} catch(e){if(e===original)valid++;}
        valid===8 && reads===2 && closes===7;
    "#,
    );
}

/// Includes compares using `SameValueZero` and observes skipped values.
/// Bad skip arguments close the iterator before reading next.
#[test]
fn includes() {
    check(
        r#"
        const m = Iterator.prototype.includes;
        let effects = 0, err = {};
        const skipped = {
            next(){return {get value(){throw err;}};},
            return(){effects=1;return {};}
        };
        try {m.call(skipped, 1, 1);} catch(e){if(e===err)effects+=2;}
        let closed=0, t=0, r=0;
        const i = {get next(){throw err;}, return(){closed++; throw err;}};
        for (const skip of [NaN,0.5,{},null,'1',-Infinity,-1,9007199254740992]) {
            try {m.call(i, 1, skip);} catch(e){
                if(e instanceof TypeError)t++;
                if(e instanceof RangeError)r++;
            }
        }
        effects===2 && t===5 && r===3 && closed===8 &&
            [NaN].values().includes(NaN) && [0].values().includes(-0,-0) &&
            ![1].values().includes(1,Infinity) && ![0,1].values().includes(0,1);
    "#,
    );
}

/// Frame exhaustion in a callback remains terminal even with a guest
/// catch and an otherwise permissive policy.
#[test]
fn frame_quota() {
    let source = r#"
        function f(n){return [n].values().some(v => v === 0 || f(v-1));}
        try { f(32); } catch (e) { 27; }
    "#;
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

/// Deep predicate re-entry runs on VM frames with a small native stack.
#[test]
fn nested_predicate() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check("function f(n){return [n].values().some(v=>v===0 || f(v-1))} f(64);");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both keys reach a Proxy through its own descriptor trap. Only the
/// first call defines an own property and later calls use strict Set.
#[test]
fn intercepted_prototype_setters() {
    check(
        r#"
        let log = "";
        const define = Reflect.defineProperty;
        Reflect.defineProperty = Reflect.set = Reflect.getOwnPropertyDescriptor = null;
        for (const key of ['constructor', Symbol.toStringTag]) {
            const d = Object.getOwnPropertyDescriptor(Iterator.prototype, key);
            const target = {};
            const proxy = new Proxy(target, {
                getOwnPropertyDescriptor(t, k) {
                    if (t !== target || k !== key) throw 'wrong lookup';
                    log += 'g';
                    return Object.getOwnPropertyDescriptor(t, k);
                },
                defineProperty(t, k, attrs) {
                    if (t !== target || k !== key || attrs.value !== 7 ||
                        !attrs.writable || !attrs.enumerable || !attrs.configurable) throw 'wrong definition';
                    log += 'd';
                    return define(t, k, attrs);
                },
                set(t, k, v, receiver) {
                    if (t !== target || k !== key || v !== 9 || receiver !== proxy) throw 'wrong set';
                    log += 's';
                    return false;
                }
            });
            if (d.set.call(proxy, 7) !== undefined || target[key] !== 7) throw 'define failed';
            try { d.set.call(proxy, 9); }
            catch(e) { if (e instanceof TypeError) log += 'e'; }
        }
        log === 'gdgsegdgse';
    "#,
    );
}

/// Exhaustion before reduce finds an accumulator explains the missing
/// initial value. An explicit undefined supplies one without reading value.
#[test]
fn empty_reduction_reports_missing_initial_value() {
    check(
        r#"
        let log = '';
        const get = {next() {log += 'n'; return {done:true, get value(){throw 1}}},
                     return(){log += 'r'; throw 2}};
        const f = function(){throw 3};
        let missing;
        try {Iterator.prototype.reduce.call(get,f)} catch (e) {missing = e}
        missing instanceof TypeError && missing.message.includes('no initial value') &&
            Iterator.prototype.reduce.call(get,f,undefined) === undefined && log === 'nn';
        "#,
    );
}
