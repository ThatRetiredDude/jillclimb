//! Indexed reads and strict writes through the public sorting methods.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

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

/// Sort obtains the present values before writing or deleting any keys.
/// Replacing the global Reflect properties cannot redirect these operations.
#[test]
fn sparse_interception() {
    check(
        r#"
        const t = {length:4, 0:3, 1:undefined, 3:2};
        let trace = '';
        const p = new Proxy(t, {
            has(t,k) { trace += 'h'+k; if(k==='3') t[3]=1; return k in t; },
            get(t,k,r) { if(r!==p) throw 1; trace += 'g'+k; return t[k]; },
            set(t,k,v,r) { if(r!==p) throw 2; trace += 's'+k; t[k]=v; return true; },
            deleteProperty(t,k) { trace += 'd'+k; return delete t[k]; }
        });
        Reflect.get = Reflect.has = Reflect.set = Reflect.deleteProperty = function() {throw 3};
        Array.prototype.sort.call(p) === p &&
            t[0] === 1 && t[1] === 3 && t[2] === undefined && (2 in t) && !(3 in t) &&
            trace === 'glengthh0g0h1g1h2h3g3s0s1s2d3';
        "#,
    );
}

/// Even a single element is read and written back without a comparison.
#[test]
fn single_element() {
    check(
        r#"
        let trace = '';
        const p = new Proxy({length:1, 0:5}, {
            has() { trace += 'h'; return true; },
            get(t,k) { trace += k; return t[k]; },
            set(t,k,v) { trace += 's'+k+v; return true; }
        });
        Array.prototype.sort.call(p, () => {throw 1});
        trace === 'lengthh0s05';
        "#,
    );
}

/// An inherited trap can install an own property before the next Get.
#[test]
fn fresh_original_receiver() {
    check(
        r#"
        const proto = new Proxy({}, {
            has(t,k) {
                if (k !== '0') return false;
                Object.defineProperty(a, k, {value:7, writable:true});
                return true;
            },
            get() { throw 1; }, set() { throw 2; }
        });
        const a = Object.create(proto);
        Object.defineProperty(a, 'length', { value:2 });
        Array.prototype.sort.call(a) === a && a[0] === 7;
        "#,
    );
}

/// `toSorted` reads through holes without Has, writes or species lookup.
#[test]
fn dense_copy() {
    check(
        r#"
        let trace = '';
        const p = new Proxy([5,,9], {
            has() { throw 1; },
            set() { throw 2; },
            get(t,k,r) {
                if(r!==p) throw 3;
                trace += k;
                if(k==='0') t[2]=1;
                return t[k];
            }
        });
        const a = Array.prototype.toSorted.call(p);
        trace === 'length012' && a[0] === 1 && a[1] === 5 && a[2] === undefined && (2 in a);
        "#,
    );
}

/// A rejected indexed write or abrupt deletion preserves earlier writes.
#[test]
fn rejected_mutation() {
    check(
        r#"
        let trace = '', marker = {};
        const target = [2,1,,];
        const traps = {
            set(t,k,v) { trace += 's'+k; if(k==='1') return false; t[k]=v; return true; },
            deleteProperty(t,k) { trace += 'd'+k; throw marker; }
        };
        const p = new Proxy(target,traps);
        try { Array.prototype.sort.call(p); } catch(e) {
            if(e instanceof TypeError && target[0]===1 && target[1]===1) trace+='t';
        }
        target[0]=3;
        delete traps.set;
        try { Array.prototype.sort.call(p); } catch(e) {
            if(e===marker && target[0]===1 && target[1]===3) trace+='x';
        }
        trace === 's0s1td2x';
        "#,
    );
}

/// A comparator can make a previously absent typed index live.
/// Strict deletion then fails after the ordered writes.
#[test]
fn resized_receiver() {
    check(
        r#"
        const b = new ArrayBuffer(2, { maxByteLength:3 });
        const a = new Uint8Array(b);
        a[0]=6; a[1]=1;
        Object.defineProperty(a,'length',{ value:3 });
        const copy = Array.prototype.toSorted.call(a);
        let refused = false;
        try { Array.prototype.sort.call(a,(x,y)=>{b.resize(3); return x-y}); }
        catch(e) { refused = e instanceof TypeError; }
        refused && a[0] === 1 && a[1] === 6 && a[2] === 0 &&
            copy[0] === 1 && copy[1] === 6 && copy[2] === undefined && (2 in copy);
        "#,
    );
}

/// Guest re-entry keeps each sort's work values in its original frame.
#[test]
fn nested_indexed_reads() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                r#"
                function visit(n) {
                    const data = [-1,0];
                    const p = new Proxy(data, {get(t,k) {
                        if(k==='1' && n>0) return 1+visit(n-1);
                        return t[k];
                    }});
                    const method = n%2 === 0 ? Array.prototype.sort : Array.prototype.toSorted;
                    const result = method.call(p, (a,b) => b-a);
                    return result === p ? data[0] : result[0];
                }
                visit(40) === 40;
                "#,
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
