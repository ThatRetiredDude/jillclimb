//! The guest can observe or intercept each read and result definition.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// A presence trap on a prototype can create a shadowing own property.
/// Each subsequent read begins on the receiver and retains its identity.
#[test]
fn live_inherited_presence() {
    check(
        r#"
        let trace = '';
        const proto = new Proxy({}, {
            has(t,k) {
                trace += 'h' + k;
                if (k === '0') Object.defineProperty(root,k,{ value: 5 });
                return k !== '1';
            },
            get(t,k,r) {
                if (r !== root || k !== '2') throw 1;
                trace += 'g' + k;
                return undefined;
            }
        });
        const root = Object.create(proto);
        Object.defineProperty(root,'length',{ value: 3 });
        Reflect.has = Reflect.get = () => { throw 2; };
        const ctx = {};
        Array.prototype.forEach.call(root,function(x,i,a) {
            if (this !== ctx || a !== root || x !== (i === 0 ? 5 : undefined)) throw 3;
            trace += 'm' + i;
        },ctx);
        trace === 'h0m0h1h2g2m2';
        "#,
    );
}

/// Searches read holes without testing presence. An accepted element
/// short-circuits even when its value is undefined.
#[test]
fn dense_short_circuit() {
    check(
        r#"
        let trace = '';
        const p = new Proxy([2,,4], {
            has() { throw 1; },
            get(t,k) { trace += 'g' + k; return t[k]; }
        });
        function hole(x,i,a) { trace += 'm' + i; return a === p && x === undefined; }
        const idx = Array.prototype.findLastIndex.call(p,hole);
        const value = Array.prototype.find.call(p,hole);
        idx === 1 && value === undefined && trace === 'glengthg2m2g1m1glengthg0m0g1m1';
        "#,
    );
}

/// Reverse reduction consumes the first present value when no initial
/// accumulator was supplied. A later trap's throw retains its identity.
#[test]
fn sparse_reverse_reduction() {
    check(
        r#"
        let trace = '';
        const marker = {}, p = new Proxy([,4,,7,], {
            has(t,k) { trace += 'h' + k; if (k === '0') throw marker; return k in t; },
            get(t,k) { trace += 'g' + k; return t[k]; }
        });
        try {
            Array.prototype.reduceRight.call(p,(acc,x,i,a) => {
                if (a !== p || acc !== 7 || x !== 4) throw 1;
                trace += 'm' + i;
            });
        } catch(e) { if (e === marker) trace += 'x'; }
        trace === 'glengthh3g3h2h1g1m1h0x';
        "#,
    );
}

/// A species can intercept definitions, mutate future inputs and return
/// false. Map retains source indices, while filter writes consecutive keys.
#[test]
fn intercepted_definitions() {
    check(
        r#"
        let trace = '';
        const source = [,4,5,6], dest = new Proxy({}, {
            defineProperty(t,k,d) {
                if (!d.configurable || !d.enumerable || !d.writable) throw 1;
                trace += 'd' + k + d.value;
                source[2] = 9;
                return d.value !== 9;
            },
            set() { throw 2; }
        });
        source.constructor = { [Symbol.species]: function(n) { trace += 's'+n; return dest; }};
        Reflect.defineProperty = () => { throw 3; };
        function visit(x,i) { trace += 'm'+i; return x; }
        try { source.map(visit); } catch(e) { if (e instanceof TypeError) trace += 'x'; }
        source[2] = 5;
        try { source.filter(visit); } catch(e) { if (e instanceof TypeError) trace += 'y'; }
        trace === 's4m1d14m2d29xs0m1d04m2d19y';
        "#,
    );
}

/// Integer-indexed species coerce each definition before the next read.
/// A typed receiver is also a valid generic array-like source.
#[test]
fn typed_indices() {
    check(
        r#"
        const source = [1,0], dest = new Uint8Array(2);
        source.constructor = {[Symbol.species]: function() { return dest; }};
        const out = source.map(x => ({valueOf() { source[1] = 7; return x + 256; }}));
        out === dest && Array.prototype.every.call(dest,x => x > 0)
            && Array.prototype.some.call(dest,x => x === 7)
            && Array.prototype.reduce.call(dest,(a,b) => a + b) === 8;
        "#,
    );
}

/// Long gaps are inert only until the next live key on any prototype.
/// Recompute after a callback changes the prototype or its indexed properties.
#[test]
fn sparse_full_array_extent() {
    let source = r#"
        const a = new Array(4294967295);
        const p = Object.create(Array.prototype);
        Object.defineProperty(p, '3000000000', {get() { return this === a ? 3 : -1; }});
        a[4294967294] = 8;
        a[700000000] = 1;
        a[900000000] = 9;
        a['0900000000'] = -2;
        a['4294967295'] = -3;
        let result = 0;
        a.forEach((x,i) => {
            result = 10 * result + x;
            if (i === 700000000) {
                Object.setPrototypeOf(a,p);
                delete a[900000000];
                a[800000000] = 2;
            }
            if (i === 3000000000) {
                delete a[4294967294];
                p[4294967294] = 4;
            }
        });
        result;
    "#;
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for mut policy in [policy, Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1234.0));
    }
}

/// A proxy introduced after an inert span observes every subsequent
/// presence test. Its abrupt completion prevents further callbacks.
#[test]
fn intercepted_after_gap() {
    check(
        r#"
        const a = new Array(1000003), marker = {};
        a[999999] = 4;
        let visits = 0, tail = '';
        const next = new Proxy({}, {has(t,k) {
            tail += k;
            if (k === '1000001') throw marker;
            return false;
        }});
        try {
            a.forEach(x => { visits += x; Object.setPrototypeOf(a,next); });
        } catch(e) {
            if (e === marker) visits++;
        }
        visits === 5 && tail === '10000001000001';
        "#,
    );
}

/// A reverse sparse fold takes its first live value as the omitted
/// accumulator and observes keys installed by later callbacks.
#[test]
fn reverse_sparse_fold() {
    check(
        r#"
        const a = new Array(1000000);
        a[800000] = 1;
        a[600000] = 2;
        a[300000] = 9;
        a[0] = 4;
        a.reduceRight((acc, x, i) => {
            if (i === 600000) {
                delete a[300000];
                a[100000] = 3;
            }
            return 10 * acc + x;
        }) === 1234;
        "#,
    );
}
