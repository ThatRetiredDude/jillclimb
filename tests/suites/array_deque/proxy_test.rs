//! Array removal and insertion through trapped property operations.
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
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// A primitive can inherit the largest array-like length. Overflow must
/// throw before reading the last item or writing the first extra one.
#[test]
fn primitive_insertion_at_length_bound() {
    check(
        r#"
        const p = Number.prototype, n = 9007199254740991;
        p.length = n;
        Object.defineProperty(p, n - 1, {get() {throw 1}});
        Object.defineProperty(p, n, {set(v) {throw 2}});
        function rejected(f) {
            try { f.call(7, 9); return false } catch (e) { return e instanceof TypeError }
        }
        rejected(Array.prototype.push) && rejected(Array.prototype.unshift) &&
            Array.prototype.push.call(7) === n
        "#,
    );
}

/// Backward moves across large gaps retain ordered effects on own and
/// inherited keys, even when the final array length overflows.
#[test]
fn sparse_unshift_at_length_bound() {
    check(
        r#"
        const a = new Array(4294967295);
        a[4294967294] = 99;
        a[20000] = 20;
        Array.prototype[10000] = 10;
        let failed = false;
        try { a.unshift(1, 2) } catch (e) { failed = e instanceof RangeError }
        failed && a.length === 4294967295 && a[0] === 1 && a[1] === 2 &&
            a[4294967296] === 99 && !(4294967294 in a) &&
            a[20002] === 20 && !(20000 in a) &&
            a[10002] === 10 && !Object.hasOwn(a, 10000)
        "#,
    );
}

/// A proxy in the prototype chain sees the same primitive box on read
/// and write. An abrupt presence test preserves the preceding move.
#[test]
fn intercepted_primitive_move() {
    check(
        r#"
        let box, log = "", caught = false;
        const marker = {};
        Number.prototype.length = 100;
        Object.setPrototypeOf(Number.prototype, new Proxy({}, {
            has(t, k) { log += "h" + k; if (k === "99") return true; throw marker },
            get(t, k, r) { log += "g" + k; box = r; return r.valueOf() },
            set(t, k, v, r) {
                log += "s" + k;
                if (r !== box) throw 1;
                return Reflect.defineProperty(r, k, {value: v});
            }
        }));
        try { Array.prototype.unshift.call(7, 9) } catch (e) { caught = e === marker }
        caught && log === "h99g99s100h98" && box[100] === 7 &&
            Object.hasOwn(box, 100) && !Object.hasOwn(box, 0) && box.length === 100
        "#,
    );
}

/// A proxy revoked during a read can block the next deletion directly
/// or intercept the next assignment through the receiver's prototype.
#[test]
fn revoked_between_read_and_edit() {
    check(
        r#"
        let reads = 0, rejected = 0;
        const t = {length: 1, get 0() { ++reads; p.revoke(); return 8 }};
        const p = Proxy.revocable(t, {});
        try { Array.prototype.pop.call(p.proxy) } catch (e) {
            if (e instanceof TypeError) ++rejected;
        }
        const parent = Proxy.revocable({}, {set() {throw 1}});
        const x = {get length() { ++reads; parent.revoke(); return 1 }};
        Object.setPrototypeOf(x, parent.proxy);
        try { Array.prototype.push.call(x, 9) } catch (e) {
            if (e instanceof TypeError) ++rejected;
        }
        rejected === 2 && reads === 2 && Object.hasOwn(t, 0) &&
            t.length === 1 && !Object.hasOwn(x, 1)
        "#,
    );
}

/// Empty calls still set length. The removed element is read directly,
/// then each moved element is checked for presence. Deletion precedes
/// the final length update and rejection prevents subsequent operations.
#[test]
fn observable_deque() {
    let setup = "let trace='', t={0:'a',length:2}, allowed=true;
        let o=new Proxy(t,{
           get(t,k,r){if(r!==o)throw 1;trace+='g'+k;return t[k]},
           has(t,k){trace+='h'+k;return k in t},
           set(t,k,v,r){if(r!==o)throw 2;trace+='s'+k;t[k]=v;return allowed},
           deleteProperty(t,k){trace+='d'+k;return allowed&&delete t[k]}
        });";
    for body in [
        "Array.prototype.shift.call(o)==='a' && trace==='glengthg0h1d0d1slength' &&
            t.length===1 && !(0 in t)",
        "Array.prototype.unshift.call(o,8)===3 && trace==='glengthh1d2h0g0s1s0slength' &&
            t.length===3 && t[0]===8 && t[1]==='a' && !(2 in t)",
        "Array.prototype.pop.call(o)===undefined && trace==='glengthg1d1slength' &&
            t.length===1 && t[0]==='a'",
        "Array.prototype.push.call(o,8,9)===4 && trace==='glengths2s3slength' && t[3]===9",
        "t.length=0;Array.prototype.pop.call(o)===undefined && trace==='glengthslength'",
        "Array.prototype.unshift.call(o)===2 && trace==='glengthslength'",
        "allowed=false;try{Array.prototype.push.call(o,8);false}
         catch(e){e instanceof TypeError && trace==='glengths2' && t.length===2}",
        "allowed=false;try{Array.prototype.shift.call(o);false}
         catch(e){e instanceof TypeError && trace==='glengthg0h1d0' && t[0]==='a'}",
    ] {
        let source = format!("{setup}{body}");
        check(&source);
    }
}

/// A getter-only inherited destination makes shift throw even in a sloppy
/// caller. A later attempt with a setter receives the original array.
#[test]
fn shift_through_inherited_accessor() {
    check(
        "let a = new Array(2), trace = '';
         let p = { get 0() { trace += 'first'; return 8; } };
         Object.setPrototypeOf(a, p);
         Object.defineProperty(a, 1, {
             configurable: true, get() { trace += 'next'; return 9; }
         });
         let shift = Array.prototype.shift, rejected = false;
         try { shift.call(a); } catch (e) { rejected = e instanceof TypeError; }
         let intact = a.length === 2 && Object.hasOwn(a, 1) && !Object.hasOwn(a, 0);
         Object.defineProperty(p, 0, {
             set(v) { if (this !== a) throw 1; trace += 'set' + v; }
         });
         rejected && intact && trace === 'firstnext' && shift.call(a) === 8 &&
             trace === 'firstnextfirstnextset9' && !Object.hasOwn(a, 1) && a.length === 1",
    );
}

/// Writes beyond a primitive String's own indices can reach a setter.
/// Earlier writes to its box remain observable after the eventual error.
#[test]
fn observable_box() {
    for script in [
        "let box, val, bad=false;
         Object.defineProperty(String.prototype,'3',{set(v){box=this;val=v}});
         try{Array.prototype.push.call('ab',4,5)}catch(e){bad=e instanceof TypeError}
         bad && val===5 && box[2]===4 && box.valueOf()==='ab' && box.length===2",
        "let box, val, bad=false;
         Object.defineProperty(String.prototype,'2',{set(v){box=this;val=v}});
         try{Array.prototype.unshift.call('ab',4,5)}catch(e){bad=e instanceof TypeError}
         bad && val==='a' && box[3]==='b' && box[0]==='a' && box.length===2",
        "let box, num;
         Object.defineProperty(Number.prototype,'length',{set(v){box=this;num=v}});
         Array.prototype.push.call(7,2)===1 && num===1 && box[0]===2 && box.valueOf()===7",
        "let box, v;
         Object.defineProperty(Number.prototype,'length',{value: 3,writable:true});
         Object.defineProperty(Number.prototype,'2',{get(){box=this;return 9}});
         Number.prototype[0]=3;Number.prototype[1]=4;
         v=Array.prototype.shift.call(5);
         v===3 && box[0]===4 && box[1]===9 && box.length===2",
    ] {
        check(script);
    }
}

/// A primitive can inherit a sparse length too large for a physical
/// array. The first getter can still terminate either shift operation.
#[test]
fn sparse_primitive_stops_at_first_getter() {
    check(
        "let a=Array.prototype, p=Number.prototype, x={}, y={}, s=false,u=false;
        Object.defineProperty(p,'length',{ value: 9007199254740990 });
        Object.defineProperty(p,'0',{ get(){throw x} });
        Object.defineProperty(p,'9007199254740989',{ get(){throw y} });
        try{a.shift.call(7)}catch(e){s=e===x}
        try{a.unshift.call(7,5)}catch(e){u=e===y}
        s && u",
    );
}

/// Push ignores a normal setter result but rejects a false proxy write.
/// Rejection of the first index also prevents the final length update.
#[test]
fn setter_and_trap_results() {
    check(
        "let log = '';
         let proto = {
             set 0(v) { if (this !== obj) throw 1; log += v; return false },
             set length(v) { if (this !== obj) throw 2; log += v; return null }
         };
         let obj = Object.create(proto);
         let count = Array.prototype.push.call(obj, 'x');
         let proxy = new Proxy(obj, {
             set(t, k, v, r) { if (r !== proxy) throw 3; log += k; return 0 }
         });
         try { Array.prototype.push.call(proxy, 'z'); false }
         catch (e) { e instanceof TypeError && count === 1 && log === 'x10' }",
    );
}
