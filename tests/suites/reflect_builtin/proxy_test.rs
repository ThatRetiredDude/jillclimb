//! Observable Proxy effects and invariants through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};
use jillclimb_host::{Local, run};

fn check(scripts: &[&str], error: Option<ErrorKind>) {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in scripts {
            let realm = Realm::from_template(&Local, &policy, &template);
            let code = run(compile(&Local, source, options, &policy)).unwrap();
            match (error, run(realm.execute(&code))) {
                (None, Ok(value)) => assert_eq!(value, Value::Boolean(true), "{source}"),
                (Some(expected), Err(ExecutionError::Exception(thrown))) => {
                    assert_eq!(
                        realm.error_kind(thrown).unwrap(),
                        Some(expected),
                        "{source}"
                    );
                }
                (_, other) => panic!("{source} produced {other:?}"),
            }
        }
    }
}

/// Inherited traps receive the original receiver. Forwarding uses the
/// retained internal methods even if the guest replaces a Reflect property.
#[test]
fn receivers_and_forwarding() {
    check(
        &[
            "let s = Symbol(), t = {}, h = {
             get(a, k, r) { return this === h && a === t && k === s && r === 5 }
         };
         Reflect.get(Object.create(new Proxy(t, h)), s, 5)",
            "let r = Proxy.revocable({}, {
             get get() { r.revoke(); return function(t, k, recv) { return recv === r.proxy } }
         });
         Reflect.get(r.proxy, 'x')",
            "let log = '', handler = new Proxy({}, {
             get(t, k) { log += k; return function() {return 7} }
         });
         Reflect.get(new Proxy({}, handler), 'x') === 7 && log === 'get'",
            "let r = new Proxy({}, { getOwnPropertyDescriptor() {throw 1} }), n = 0;
         Reflect.set({set x(v) { if (this === r) n = v }}, 'x', 3, r) && n === 3",
            "let log = '', r = new Proxy({}, {
             getOwnPropertyDescriptor(t, k) {log += 'own'},
             defineProperty(t, k, d) {
                 log += 'def';
                 return d.value === 17 && d.enumerable && d.writable && d.configurable
             }
         });
         Reflect.set({}, 'x', 17, r) && log === 'owndef'",
            "let t = { x: 1 }, h = { defineProperty(t, k, d) {
             return k === 'x' && d.value === 42 && Reflect.ownKeys(d).length === 1
         }};
         Reflect.set(new Proxy(t, h), 'x', 42) && t.x === 1",
            "let t = {}, p = new Proxy(t, {});
         Reflect.setPrototypeOf(p, null) && Reflect.getPrototypeOf(t) === null &&
         Reflect.isExtensible(p) && Reflect.preventExtensions(p) && !Reflect.isExtensible(t)",
            "let t = { x: 1 }, p = new Proxy(t, {}), get = Reflect.get, del = Reflect.deleteProperty;
         Reflect.get = () => 0; Reflect.deleteProperty = () => false;
         get(p, 'x') === 1 && del(p, 'x') && !Reflect.has(p, 'x')",
        ],
        None,
    );
}

/// Target metadata is captured after the trap but before converting its
/// report. `HasProperty` and `Get` each start from the original descriptor.
#[test]
fn descriptor_observation_order() {
    check(
        &[
            "let log = '', inner = new Proxy({}, {
             getOwnPropertyDescriptor() { log += 'd' },
             isExtensible() { log += 'e'; return true }
         });
         let outer = new Proxy(inner, { getOwnPropertyDescriptor() {
             log += 't'; return {configurable:true, get value() { log += 'v'; return 1 }}
         }});
         Reflect.getOwnPropertyDescriptor(outer, 'x').value === 1 && log === 'tdev'",
            "let inner = new Proxy({}, {isExtensible() {throw 3}});
         let outer = new Proxy(inner, {getOwnPropertyDescriptor() {}});
         Reflect.getOwnPropertyDescriptor(outer, 'x') === undefined",
            "let t = {}, p = new Proxy(t, {getOwnPropertyDescriptor() {
             return {configurable:true, get value() { Reflect.preventExtensions(t); return 42 }}
         }});
         Reflect.getOwnPropertyDescriptor(p, 'x').value === 42 && !Reflect.isExtensible(t)",
            "let log = '', t = {}, d = new Proxy({}, {
             has(t, k) { log += k + ' '; return k === 'value' },
             get(t, k) { log += 'read '; return 42 }
         });
         Reflect.defineProperty(t, 'x', d) && t.x === 42 &&
         log === 'enumerable configurable value read writable get set '",
            "let d = Object.create(new Proxy({}, {
             has(t, k) {
                 if (k === 'value') { Reflect.setPrototypeOf(d, { value: 11 }); return true }
                 return false
             },
             get() { throw 9 }
         }));
         let t = {}; Reflect.defineProperty(t, 'x', d) && t.x === 11",
            "let t = {}, d = Object.create(null), p = new Proxy(t, {});
         d.value = 3; Object.prototype.get = 1;
         Reflect.defineProperty(p, 'x', d) && t.x === 3",
            "let p = new Proxy({}, {defineProperty(t, k, d) {
             let keys = Reflect.ownKeys(d);
             return Reflect.getPrototypeOf(d) === Object.prototype && keys.length === 4 &&
                 keys[0] === 'get' && keys[1] === 'set' &&
                 keys[2] === 'enumerable' && keys[3] === 'configurable'
         }});
         Reflect.defineProperty(p, 'x', {configurable:true, enumerable:true, get(){}, set(v){}})",
            "let r = Proxy.revocable({}, {}), log = ''; r.revoke();
         try {
             Reflect.defineProperty(r.proxy, {toString(){log += 'k'; return 'x'}},
                                    {get value(){log += 'd'}})
         } catch (e) { log += e.name }
         log === 'kdTypeError'",
        ],
        None,
    );
}

/// Proxy ownKeys reads the complete typed list before rejecting duplicates.
/// The original order, including symbols, survives exact-set validation.
#[test]
fn key_list_effects() {
    check(
        &[
            "let target = Object.freeze({ x: 1 });
             let r = Proxy.revocable(target, {
                 get ownKeys() { r.revoke(); return () => ['x'] }
             });
             let keys = Reflect.ownKeys(r.proxy);
             try { Reflect.ownKeys(r.proxy); false }
             catch (e) { e instanceof TypeError && keys.length === 1 && keys[0] === 'x' }",
            "let sentinel = {}, caught;
         let p = new Proxy({}, {ownKeys() {
             return {length:3, 0:'a', 1:'a', get 2() {throw sentinel}}
         }});
         try {Reflect.ownKeys(p)} catch(e) {caught=e}
         caught === sentinel && Reflect.ownKeys({ z: 1 })[0] === 'z'",
            "let s = Symbol(), t = { a: 1 }; t[s] = 2; Reflect.preventExtensions(t);
         let keys = Reflect.ownKeys(new Proxy(t, {ownKeys(){return [s,'a']}}));
         keys.length === 2 && keys[0] === s && keys[1] === 'a'",
            "let log = '', list = new Proxy({}, {
             get(t, k) {log += k; return k === 'length' ? 2 : k}
         });
         let keys = Reflect.ownKeys(new Proxy({}, {ownKeys(){return list}}));
         keys.length === 2 && keys[1] === '1' && log === 'length01'",
            "let log = '', t = new Proxy({ a: 1 }, {
             isExtensible() {log += 'e'; return true},
             ownKeys() {log += 'k'; return ['a']},
             getOwnPropertyDescriptor() {log += 'd'; return { configurable: true }}
         });
         let p = new Proxy(t, {ownKeys() {log += 't'; return ['x']}});
         Reflect.ownKeys(p)[0] === 'x' && log === 'tekd'",
        ],
        None,
    );
}

/// A successful trap cannot hide or misrepresent non-configurable state,
/// pretend to close an open target or change its completed request.
#[test]
fn rejected_traps() {
    check(
        &[
            "Reflect.getPrototypeOf(new Proxy({}, {getPrototypeOf(){return 1}}))",
            "let t={}; Reflect.preventExtensions(t);
         Reflect.setPrototypeOf(new Proxy(t,{setPrototypeOf(){return true}}),null)",
            "Reflect.isExtensible(new Proxy({}, {isExtensible(){return false}}))",
            "Reflect.preventExtensions(new Proxy({}, {preventExtensions(){return 1}}))",
            "Reflect.get(new Proxy({}, {get(t,k){Reflect.defineProperty(t,k,{ value: 1 }); return 2}}),'x')",
            "Reflect.set(new Proxy({}, {set(t,k){Reflect.defineProperty(t,k,{ value: 0 }); return true}}),'x',-0)",
            "let t={ x: 2 }; Reflect.preventExtensions(t); Reflect.has(new Proxy(t,{has(){return 0}}),'x')",
            "Reflect.deleteProperty(new Proxy({}, {deleteProperty(t,k){Reflect.defineProperty(t,k,{});return true}}),'x')",
            "Reflect.getOwnPropertyDescriptor(new Proxy({}, {getOwnPropertyDescriptor(){return {}}}),'x')",
            "Reflect.getOwnPropertyDescriptor(new Proxy([], {getOwnPropertyDescriptor(){return { value: 0 }}}),'length')",
            "Reflect.defineProperty(new Proxy([], {defineProperty(){return true}}),'length',{ writable: false })",
            "let p = new Proxy({}, {defineProperty(t,k,d){d.configurable=true;return true}});
         Reflect.defineProperty(p,'x',{ configurable: false })",
            "Reflect.ownKeys(new Proxy([], {ownKeys(){return []}}))",
            "Reflect.ownKeys(new Proxy({}, {ownKeys(){return [1]}}))",
            "Reflect.ownKeys(new Proxy({}, {ownKeys(){return ['x','x']}}))",
            "let r = Proxy.revocable({},{}); Reflect.get(r.proxy,{toString(){r.revoke();return 'x'}})",
        ],
        Some(ErrorKind::Type),
    );
}

/// Deep forwarding is iterative. A frame quota terminates outside guest
/// exception handling even when a missing trap forwards repeatedly.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let source = "let obj={ x: 1 }, i=0, answer;
            while(i<256){obj=new Proxy(obj,{});i++}
            try {answer=Reflect.get(obj,'x')} catch(e) {answer=2}
            answer";
            let mut policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
            policy.set(Resource::Frames, Limit::Finite(8));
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

/// A computed numeric key escapes as a string through an inherited proxy
/// even when no guest property has ever used that spelling.
#[test]
fn observed_primitive_names() {
    check(
        &[
            "let n = 123890, seen, child = Object.create(new Proxy({}, {
            get(t,k,r) { seen=k; return r === child }
         }));
         Reflect.get(child, {toString(){return n}}) &&
         typeof seen === 'string' && Number(seen) === n",
            "let key, p = new Proxy({}, {set(t,k,v,r) {key=k; return v === 2 && r === p}});
         Reflect.set(p, 176543, 2) && typeof key === 'string' && Number(key) === 176543",
            "let t = {}, a = new Proxy(t,{});
         Reflect.defineProperty(a, 893456, {value:1,configurable:true}) &&
         Reflect.has(a, 893456) && Reflect.deleteProperty(a, 893456) && !Reflect.has(t, 893456)",
        ],
        None,
    );
}

/// Key coercion precedes the attribute getters. The final definition
/// sees a property added or a proxy revoked by those getters.
#[test]
fn changed_during_definition() {
    check(
        &[
            "let t={}, log='', k={toString(){log+='k';return 324179}};
             let d={get value(){log+='v';t[324179]=1;Object.preventExtensions(t);return 2}};
             Object.defineProperty(t,k,d)===t && log==='kv' && t[324179]===2 &&
                 Reflect.getOwnPropertyDescriptor(t,324179).writable",
            "let p=Proxy.revocable({},{defineProperty(){throw 1}}), ran=0, err;
             let d={get value(){ran++;p.revoke();return 2}};
             try {Reflect.defineProperty(p.proxy,813421,d)}catch(e){err=e}
             ran===1 && err instanceof TypeError",
        ],
        None,
    );
}

/// An inherited write can ignore an invalid index, reject a definition or
/// throw during conversion. Proxy forwarding preserves each outcome.
#[test]
fn inherited_write_outcomes() {
    check(
        &[
            "let o = Object.create(new Uint8Array(1)), p = new Proxy(o, {});
             let value = { valueOf() { throw 1 } };
             Reflect.set(p, 1, value, o) && !Object.hasOwn(o, 1) &&
             Reflect.set(p, 0, value, o) && o[0] === value",
            "let receiver = new Proxy({}, { defineProperty() { return false } });
             let home = { write() { 'use strict'; super.x = 1 } };
             let rejected = !Reflect.set({}, 'x', 1, receiver);
             try { home.write.call(receiver); false }
             catch (e) { rejected && e instanceof TypeError && !Object.hasOwn(receiver, 'x') }",
            "let view = new BigInt64Array([3n]);
             let receiver = new Proxy(view, { defineProperty: Reflect.defineProperty });
             let value = { valueOf() { throw view } };
             try { Reflect.set({}, 0, value, receiver); false }
             catch (e) { e === view && view[0] === 3n }",
        ],
        None,
    );
}

/// A nested Proxy reads the descriptor after the trap. Errors are fresh,
/// use the realm intrinsic and reveal neither the key nor the rejected value.
#[test]
fn property_trap_diagnostics() {
    check(
        &[r"
        const Type = TypeError;
        TypeError = function() { throw 42; };
        const raw = {}, key = Symbol('secret-name'), marker = {};
        const poison = { [Symbol.toPrimitive]() { throw marker; } };
        let trace = '', answer = poison, previous;
        const inner = new Proxy(raw, {
            getOwnPropertyDescriptor(t, k) {
                trace += 'd';
                return Reflect.getOwnPropertyDescriptor(t, k);
            },
            isExtensible() { throw marker; }
        });
        const outer = new Proxy(inner, {
            get(t, k) {
                trace += 'g';
                if (k === key) Object.defineProperty(raw, key, {value: -0});
                return answer;
            },
            set() { trace += 's'; return poison; },
            has() { trace += 'h'; return 0; },
            deleteProperty() { trace += 'r'; return poison; }
        });
        function reject(op, property, reason, order) {
            trace = '';
            try { Reflect[op](outer, property, poison); }
            catch (e) {
                if (Object.getPrototypeOf(e) !== Type.prototype || e === previous) return false;
                previous = e;
                const d = Object.getOwnPropertyDescriptor(e, 'message');
                return trace === order && d.writable && d.configurable && !d.enumerable &&
                    d.value.startsWith('Proxy ' + op + ':') && d.value.includes(reason) &&
                    !d.value.includes('secret-name');
            }
            return false;
        }
        answer = +0;
        if (!reject('get', key, 'frozen property', 'gd') ||
            !reject('set', key, 'frozen property', 'sd') ||
            !reject('has', key, 'non-configurable', 'hd') ||
            !reject('deleteProperty', key, 'non-configurable', 'rd')) throw 1;
        if (!Reflect.set(outer, key, -0)) throw 2;
        Object.defineProperty(raw, 'secret-name', {get: undefined, set: undefined});
        answer = poison;
        if (!reject('get', 'secret-name', 'without a getter', 'gd') ||
            !reject('set', 'secret-name', 'no setter', 'sd')) throw 3;
        answer = undefined;
        Reflect.get(outer, 'secret-name') === undefined
    "],
        None,
    );
}

/// Prototype lookup runs only after a successful extensibility check.
/// Nested abrupt completions take precedence over outer Proxy errors.
#[test]
fn prototype_trap_diagnostics() {
    check(
        &[r"
        const raw = Object.create(null), marker = {};
        let trace = '', fail = false, proto = 1;
        const inner = new Proxy(raw, {
            isExtensible(t) {
                trace += 'e';
                if (fail) throw marker;
                return Reflect.isExtensible(t);
            },
            getPrototypeOf(t) { trace += 'p'; return Reflect.getPrototypeOf(t); }
        });
        const outer = new Proxy(inner, {
            getPrototypeOf() { trace += 'g'; return proto; },
            setPrototypeOf() { trace += 's'; return 1; },
            isExtensible() { trace += 'i'; return false; },
            preventExtensions() { trace += 'n'; return true; }
        });
        function reject(op, reason, order) {
            trace = '';
            try { Reflect[op](outer, marker); }
            catch (e) {
                return trace === order && e instanceof TypeError &&
                    e.message.startsWith('Proxy ' + op + ':') && e.message.includes(reason);
            }
            return false;
        }
        if (!reject('getPrototypeOf', 'object or null', 'g') ||
            !reject('isExtensible', 'extensibility', 'ie') ||
            !reject('preventExtensions', 'extensible', 'ne')) throw 1;
        proto = marker;
        trace = '';
        if (Reflect.getPrototypeOf(outer) !== marker || trace !== 'ge') throw 2;
        Object.preventExtensions(raw);
        if (!reject('getPrototypeOf', 'non-extensible', 'gep') ||
            !reject('setPrototypeOf', 'non-extensible', 'sep') ||
            !Reflect.setPrototypeOf(outer, null)) throw 3;
        fail = true;
        trace = '';
        let thrown;
        try { Reflect.getPrototypeOf(outer); } catch (e) { thrown = e; }
        thrown === marker && trace === 'ge'
    "],
        None,
    );
}

/// A non-extensible target cannot hide an own property. Once the trap
/// really deletes it, an inherited property imposes no such restriction.
#[test]
fn successful_delete_and_hidden_own_property() {
    check(
        &[r"
        const raw = Object.create({key: 1});
        raw.key = 2;
        Object.preventExtensions(raw);
        let erase = false, trace = '';
        const inner = new Proxy(raw, {
            getOwnPropertyDescriptor(t, k) { trace += 'd'; return Reflect.getOwnPropertyDescriptor(t, k); },
            isExtensible(t) { trace += 'e'; return Reflect.isExtensible(t); }
        });
        const outer = new Proxy(inner, {
            deleteProperty() { if (erase) delete raw.key; return true; },
            has() { return false; }
        });
        let rejects = 0;
        for (const op of ['has', 'deleteProperty']) {
            trace = '';
            try { Reflect[op](outer, 'key'); }
            catch (e) {
                if (trace === 'de' && e instanceof TypeError &&
                    e.message.startsWith('Proxy ' + op + ':') && e.message.includes('non-extensible')) ++rejects;
            }
        }
        erase = true;
        trace = '';
        rejects === 2 && Reflect.deleteProperty(outer, 'key') && !Reflect.has(outer, 'key') &&
            trace === 'dd' && raw.key === 1
    "],
        None,
    );
}
