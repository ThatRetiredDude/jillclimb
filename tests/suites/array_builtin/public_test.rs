//! Array built-ins reached through compiled JavaScript.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// A copied event queue retains its callbacks independently of edits to
/// the original. Slice also accepts the array-like arguments object.
#[test]
fn queue() {
    check(
        "let trace=0;function add(n){trace=10*trace+n} \
           function copy(){return Array.prototype.slice.call(arguments,1)} \
           let events=copy('name',function(){add(2)},function(){add(3)});\
           let saved=events.slice(); events.pop(); events.shift(); \
           saved.unshift(function(){add(1)}); saved.push(function(){add(4)});\
           while(saved.length){saved.shift()()} events.length===0 && trace===1234",
    );
}

/// A string contributes one own property per UTF-16 code unit. Slicing any
/// primitive allocates a fresh Array without looking up its constructor.
#[test]
fn primitive_slices() {
    check(
        r#"
        const slice = Array.prototype.slice;
        Object.defineProperty(String.prototype, "constructor", {get() { throw 1 }});
        const pair = slice.call("a\u{10001}b", 1, -1);
        const empty = slice.call(7);
        Array.isArray(pair) && pair.length === 2 &&
            pair[0] === "\ud800" && pair[1] === "\udc01" &&
            Array.isArray(empty) && empty.length === 0 && empty !== slice.call(7)
        "#,
    );
}

/// A strict length getter sees the same boxed receiver as the later
/// indexed read, even when length conversion invokes another guest call.
#[test]
fn slice_retains_boxed_identity() {
    check(
        r#"
        Object.defineProperty(Number.prototype, "length", { get() {
            "use strict";
            const box = this;
            return {valueOf() { box[0] = box; return 1 }};
        }});
        const a = Array.prototype.slice.call(7);
        a.length === 1 && a[0] === a[0][0] && a[0].valueOf() === 7
        "#,
    );
}

/// Null receivers, invalid bounds and an unrepresentable intrinsic length
/// fail in that order. No indexed getter runs before species creation.
#[test]
fn slice_abrupt_order() {
    check(
        r#"
        const slice = Array.prototype.slice;
        Number.prototype.length = 4294967296;
        Object.defineProperty(Number.prototype, 0, {get() { throw 1 }});
        let log = "";
        const start = {valueOf() { log += "s"; return 0 }};
        const end = {valueOf() { log += "e"; return 1n }};
        try { slice.call(null, start, end) } catch (e) {
            if (e instanceof TypeError) log += "n";
        }
        try { slice.call(7, start, end) } catch (e) {
            if (e instanceof TypeError) log += "t";
        }
        try { slice.call(7, start) } catch (e) {
            if (e instanceof RangeError) log += "r";
        }
        log === "nsetsr"
        "#,
    );
}

/// Even a sloppy caller sees a `TypeError` when the species proxy rejects
/// the final length write. Earlier data property definitions remain visible.
#[test]
fn rejected_slice_length() {
    check(
        r#"
        const array = [7];
        const result = {};
        let rejected = false;
        array.constructor = { [Symbol.species]: function() {
            return new Proxy(result, {set(t, key, n) {
                rejected = key === "length" && n === 1 && t[0] === 7;
                return false;
            }});
        }};
        try { array.slice(); false } catch (e) {
            e instanceof TypeError && rejected && result[0] === 7 && !("length" in result)
        }
        "#,
    );
}

/// Missing and present undefined elements differ for strict searches.
/// `SameValueZero` finds NaN. Relative indexing handles either end.
#[test]
fn searches() {
    check(
        "let a=new Array(4);a[1]=undefined;a[2]=NaN;\
           Array.isArray(a) && a.includes(NaN) && a.includes(undefined,3) && \
           a.indexOf(NaN)===-1 && a.indexOf(undefined)===1 && a.lastIndexOf(undefined)===1",
    );
    check("let a=Array.of(3,5,7);a.at(-1)===7 && a.at(-3)===3 && a.at(-4)===undefined");
}

/// Generic movement reads a getter and invokes a destination setter
/// before consulting the next property. Both receive the original object.
#[test]
fn receiver() {
    check(
        "let trace=0; let obj={length:3,1:4, \
           get 0(){trace=1;return this.length}, \
           set 0(v){trace=trace*10+v;this[2]=8}}; \
           Array.prototype.shift.call(obj)===3 && trace===14 && obj[1]===8 && obj.length===2",
    );
}

/// A species constructor receives the requested count. The result can
/// be an ordinary object whose length setter throws after defined elements.
#[test]
fn species() {
    check(
        "let target={set length(n){throw n}};let a=[3,4];let count=0;\
           function make(n){count=n;return target} a.constructor={[Symbol.species]:make};\
           try{a.slice(-1);false}catch(e){e===1 && count===1 && target[0]===4}",
    );
}

/// Construction reads the new target's prototype exactly once, before
/// checking an invalid sparse length, and with the genuine receiver.
#[test]
fn constructor_prototype() {
    for script in [
        "let seen=0, base={}, ctor=new Proxy(function(){},{
            get(t,k,r){if(k!=='prototype'||r!==ctor)throw 7;seen++;return base}
          });
          Reflect.get=function(){throw 8};
          let a=Reflect.construct(Array,[1,2],ctor);
          let b=Reflect.construct(Array,[5],ctor);
          Array.isArray(a) && seen===2 && Object.getPrototypeOf(a)===base &&
          a.length===2 && a[1]===2 && Object.getPrototypeOf(b)===base &&
          b.length===5 && !(0 in b)",
        "let tag={}, ctor=new Proxy(function(){},{get(){throw tag}});
         try{Reflect.construct(Array,[-1],ctor);false}catch(e){e===tag}",
        "let ctor=new Proxy(function(){},{get(){return null}});
         let a=Reflect.construct(Array,[],ctor);
         Array.isArray(a) && Object.getPrototypeOf(a)===Array.prototype",
    ] {
        check(script);
    }
}

/// Only a non-object prototype triggers realm lookup, where a new
/// target revoked during the property read must now be rejected.
#[test]
fn revoke_during_prototype_get() {
    check(
        "function test(proto) {
           let pair=Proxy.revocable(function(){},{
             get(t,k){if(k!=='prototype')throw 1;pair.revoke();return proto}
           });
           return Reflect.construct(Array,[],pair.proxy)
         }
         let base={}, a=test(base), threw=false;
         try{test(0)}catch(e){threw=e instanceof TypeError}
         threw && Array.isArray(a) && Object.getPrototypeOf(a)===base",
    );
}

/// A bound new target needs its underlying realm only after a
/// primitive prototype result, even if the getter revokes the target.
#[test]
fn bound_prototype_realm() {
    check(
        "let base={}, calls=0;
         function make(proto,len) {
             const pair=Proxy.revocable(function(){},{});
             const target=pair.proxy.bind(null);
             Object.defineProperty(target,'prototype',{get(){
                 if(this!==target)throw 1;
                 calls++;
                 pair.revoke();
                 return proto
             }});
             return Reflect.construct(Array,[len],target)
         }
         let a=make(base,-0), type=false, range=false;
         try {make(17,-1)} catch(e) {type=e instanceof TypeError}
         try {make(base,-1)} catch(e) {range=e instanceof RangeError}
         type && range && calls===3 && a.length===0 && Object.getPrototypeOf(a)===base",
    );
}

/// Nested protected construction preserves argument windows and the
/// prototype selected by each getter using a bounded native stack.
#[test]
fn reentrant_prototype() {
    std::thread::Builder::new().stack_size(128 * 1024).spawn(|| {
        check(
            "let n=64;
             const target=new Proxy(function(){},{get(t,k,r){
                 if(r!==target || k!=='prototype')throw 1;
                 const i=n--;
                 if(i===0)return null;
                 return Reflect.construct(Array,[i,-i],target)
             }});
             Reflect.get=undefined;
             let a=Reflect.construct(Array,[4],target), ok=n===-1&&a.length===4&&!Object.hasOwn(a,0);
             for(let i=64;i>0;i--){
                 a=Object.getPrototypeOf(a);
                 ok=ok&&a[0]===i&&a[1]===-i;
             }
             ok && Object.getPrototypeOf(a)===Array.prototype"
        );
    }).unwrap().join().unwrap();
}

/// `[[Set]]` checks writability before coercion. `ArraySetLength` then uses the
/// current descriptor after both conversions, even if the first froze it.
#[test]
fn freeze_during_length_conversion() {
    check(
        "let a=[], reads=0;
         let value={valueOf(){ reads++; Object.freeze(a); return 0 }};
         Reflect.set(a,'length',value) && reads===2 &&
         !Reflect.set(a,'length',value) && reads===2 &&
         Reflect.defineProperty(a,'length',{value}) && reads===4",
    );
}

/// A proxy can forward a write to a non-configurable, writable length.
/// Rejection of a later shrink throws in strict mode after partial deletion.
#[test]
fn blocked_proxy_shrink() {
    check(
        "'use strict';
         let a=[], p=new Proxy(a,{defineProperty:Reflect.defineProperty});
         Object.defineProperty(a,4294967293,{value:7});
         let grew=a.length===4294967294 && Reflect.set(a,'length','4294967295',p) &&
             a.length===4294967295;
         a[4294967294]=8;
         a[4294967295]=9;
         let rejected=false;
         try { p.length=4294967293 } catch (e) { rejected=e instanceof TypeError }
         grew && rejected && a.length===4294967294 && a[4294967293]===7 &&
         !(4294967294 in a) && a[4294967295]===9",
    );
}

/// A copied sort reads inherited UTF-16 indices and invokes a getter on
/// the original receiver. Later reads see its edits and materialize holes.
#[test]
fn copied_sort_of_inherited_string() {
    check(
        "let parent = new String('aaaaaaaaaa\\uD800'), obj = Object.create(parent);
         Object.defineProperty(obj, 'length', { value: 14 });
         Object.defineProperty(parent, 11, { get() { this[12] = '!'; return 'b' } });
         let result = Array.prototype.toSorted.call(obj);
         result.length === 14 && result[0] === '!' && result[10] === 'a' &&
         result[11] === 'b' && result[12] === '\\uD800' &&
         Object.hasOwn(result, 13) && result[13] === undefined &&
         Object.hasOwn(obj, 12) && !(12 in parent) && !(13 in obj)",
    );
}

/// Slice offsets apply through the last legal array index. A getter may
/// replace a later own key with a non-enumerable inherited one.
#[test]
fn sparse_slice_with_live_prototype() {
    check(
        r#"
        const last = 4294967294, first = last / 2;
        const a = new Array(last + 1), parent = Object.create(Array.prototype);
        a[last] = 8;
        Object.defineProperty(a, first, {get() {
            delete this[last];
            Object.setPrototypeOf(this, parent);
            Object.defineProperty(parent, last, {value: 9});
            parent[12] = 1;
            return this === a ? 7 : 0;
        }});
        const result = a.slice(11);
        result.length === last - 10 && !Object.hasOwn(result, 1) &&
            result[first - 11] === 7 && result[last - 11] === 9 &&
            Object.hasOwn(result, last - 11) && !Object.hasOwn(a, last)
        "#,
    );
}

/// Concat may write into the argument it is still reading. Earlier
/// definitions can replace a later value, and holes preserve old keys.
#[test]
fn sparse_concat_into_aliased_input() {
    check(
        r#"
        const n = 3000000000, a = new Array(4), b = new Array(n);
        a.constructor = {[Symbol.species]: function() { return b }};
        b[n - 5] = 7;
        b[n - 1] = 9;
        a.concat(b) === b && b.length === n + 4 &&
            b[n - 5] === 7 && b[n - 1] === 7 && b[n + 3] === 7 &&
            !(0 in b) && !(n in b)
        "#,
    );
}

/// A splice result definition can install a proxy on the source chain.
/// Subsequent holes run `HasProperty` in order and preserve a thrown marker.
#[test]
fn sparse_splice_observes_new_proxy() {
    check(
        r#"
        const n = 1000000000, a = new Array(n + 4), marker = {}, data = {};
        let next = n + 1, caught = false;
        const parent = new Proxy({}, {has(t, k) {
            if (+k !== next++) throw 1;
            if (+k === n + 2) throw marker;
            return false;
        }});
        const result = new Proxy(data, {defineProperty(t, k, d) {
            Object.setPrototypeOf(a, parent);
            return Reflect.defineProperty(t, k, d);
        }});
        a.constructor = {[Symbol.species]: function() { return result }};
        a[n] = 7;
        try { a.splice(3) } catch (e) { caught = e === marker }
        caught && next === n + 3 && data[n - 3] === 7 && !("length" in data) &&
            a[n] === 7 && a.length === n + 4
        "#,
    );
}

/// `ArraySetLength` rejects mismatched conversions with a fresh intrinsic
/// `RangeError` without exposing the value or coercing it again.
#[test]
fn invalid_length_diagnostic() {
    check(
        r#"
        const range = RangeError;
        const a = [5, 6], message = "Array length must be assigned a finite positive integer";
        globalThis.RangeError = () => { throw 1; };
        let calls = 0, last;
        const value = { [Symbol.toPrimitive](hint) {
            if (hint !== "number") throw 2;
            return ++calls;
        } };
        function rejects(change) {
            try { change(); return false; } catch (e) {
                const d = Object.getOwnPropertyDescriptor(e, "message");
                if (Object.getPrototypeOf(e) !== range.prototype || e === last || !d ||
                    d.value !== message || !d.writable || d.enumerable || !d.configurable)
                    return false;
                last = e;
                return a.length === 2 && a[1] === 6;
            }
        }
        let ok = rejects(() => { a.length = "private input"; }) &&
            rejects(() => Reflect.set({}, "length", value, a)) && calls === 2 &&
            rejects(() => Object.defineProperty(a, "length", { value: 1.5, writable: false })) &&
            rejects(() => Reflect.defineProperty(new Proxy(a, {}), "length", { value: 2**32 }));
        a.length = -0;
        ok && a.length === 0 && !(1 in a)
        "#,
    );
}

/// A failed final length write preserves earlier index writes, but a
/// read-only assignment must reject before converting the proposed value.
#[test]
fn length_failure_order() {
    check(
        r#"
        const a = [], max = 2**32 - 1;
        a.length = max;
        let overflow = false;
        try { a.splice(max, 0, "last"); } catch (e) {
            overflow = e instanceof RangeError &&
                e.message === "Array length must be assigned a finite positive integer";
        }
        Object.defineProperty(a, "length", { writable: false });
        const token = {}, value = { valueOf() { throw token; } };
        let refused = !Reflect.set(a, "length", value), forwarded = false;
        try { Reflect.defineProperty(a, "length", {value}); } catch (e) {
            forwarded = e === token;
        }
        overflow && refused && forwarded && a.length === max && a[max] === "last"
        "#,
    );
}
