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
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Join reads live elements after separator conversion, including
/// inherited data. Absent and nullish elements contribute empty fields.
#[test]
fn join() {
    check(
        "let a=new Array(4); Array.prototype[1]=7; a[2]=null; a[3]=true;\
           a.join()===',7,,true' && a.join(null)==='null7nullnulltrue'",
    );
    check(
        "let a=[1,2];let sep={toString:function(){a[0]=3;a[2]=4;return '-'}};\
           a.join(sep)==='3-2' && a.length===3",
    );
    check(
        "let o={toString:function(){return undefined}};\
           [o,null,19n].join('/')==='undefined//19'",
    );
    check(
        "let mark={}; let sep={toString:function(){throw mark}}; \
           try{[].join(sep);false}catch(e){e===mark}",
    );
    check(
        "let mark={};let read=false;let x={length:2,get 0(){throw mark},get 1(){read=true}};\
           try{Array.prototype.join.call(x);false}catch(e){e===mark && !read}",
    );
}

/// Array string conversion calls the live join method with zero arguments.
/// A non-callable join falls back to the original object tag operation.
#[test]
fn to_string() {
    check("let a=[1,[2,3],4]; a.toString()==='1,2,3,4'");
    check("let a=[2];a.join=function(){return this===a && arguments.length===0};a.toString()");
    check(
        "let a=[2]; a.join=null;Object.prototype.toString=function(){return 'wrong'};\
           a[Symbol.toStringTag]='Special'; a.toString()==='[object Special]'",
    );
}

/// Null and invalid typed receivers fail before separator conversion.
/// A symbolic separator fails even for an empty array.
#[test]
fn join_conversion_errors() {
    check(
        r#"
        let calls = 0;
        const separator = { toString() { ++calls; return Symbol() }};
        function rejects(method, receiver) {
            if (typeof method !== "function") return false;
            try { method.call(receiver, separator) } catch (e) { return e instanceof TypeError }
            return false;
        }
        rejects(Array.prototype.join, null) &&
            rejects(Uint8Array.prototype.join, 1) && calls === 0 &&
            rejects(Array.prototype.join, []) && calls === 1
        "#,
    );
}

/// A join getter is sampled once per conversion. The callable case returns
/// its result untouched. Only the non-callable case reads the object tag.
#[test]
fn live_join_getter() {
    check(
        r#"
        const convert = Array.prototype.toString;
        const result = {};
        let log = "";
        const obj = {
            get join() {
                log += "g";
                if (log === "g") return function() {
                    if (this !== obj || arguments.length !== 0) throw 1;
                    log += "j";
                    return result;
                };
                return 0;
            },
            get [Symbol.toStringTag]() { log += "t"; return "Custom" }
        };
        convert.call(obj) === result && convert.call(obj) === "[object Custom]" && log === "gjgt"
        "#,
    );
}

/// Nullish receivers fail before locale access. Replacing the global
/// `TypeError` binding cannot change the error's intrinsic prototype.
#[test]
fn nullish_locale_receiver() {
    check(
        r#"
        const Type = TypeError, convert = Array.prototype.toLocaleString;
        const locale = new Proxy({}, {get() {throw 1}});
        TypeError = null;
        for (const receiver of [null, undefined]) {
            try { convert.call(receiver, locale); throw 2 }
            catch (e) {
                if (!(e instanceof Type) || !e.message.includes("'this' is null or undefined"))
                    throw e;
            }
        }
        true
    "#,
    );
}

/// Locale result coercion runs before the next indexed read, even when both
/// ordinary conversion methods are needed to produce a primitive.
#[test]
fn locale_result_order() {
    check(
        r#"
        let log = "";
        const text = {
            toString() { log += "s"; return this },
            valueOf() { log += "v"; return 13 }
        };
        const item = { toLocaleString() { log += "l"; return text } };
        const obj = {
            length: 2,
            get 0() { log += "a"; return item },
            get 1() { log += "b"; return null }
        };
        Array.prototype.toLocaleString.call(obj) === "13," && log === "alsvb"
        "#,
    );
}

/// A missing method, non-callable method or Symbol result aborts conversion.
/// A throwing getter preserves the exact guest exception.
#[test]
fn locale_method_errors() {
    check(
        r#"
        const convert = Array.prototype.toLocaleString;
        const mark = {};
        const obj = {length: 2, get 1() { throw 1 }};
        function rejects(item) {
            obj[0] = item;
            try { convert.call(obj) } catch (e) { return e instanceof TypeError }
            return false;
        }
        const refused = rejects(Object.create(null)) && rejects({toLocaleString: 0}) &&
            rejects({get toLocaleString() { return {} }}) &&
            rejects({toLocaleString() { return Symbol() }});
        obj[0] = {get toLocaleString() { throw mark }};
        try { convert.call(obj); false } catch (e) { refused && e === mark }
        "#,
    );
}

/// Locale conversion passes both locale arguments, preserves the receiver,
/// and stringifies method results even when the result is nullish.
#[test]
fn locales() {
    check(
        "let n=0; let e={get toLocaleString(){return f}};\
           function f(a,b){n=this===e && arguments.length===2 ? a*b : 0;return null}\
           [e,null].toLocaleString(3,4)==='null,' && n===12",
    );
    check(
        "let x={toLocaleString:function(){return undefined}};\
           [null,x].toLocaleString()===',undefined'",
    );
}

/// Element Get reads through holes in index order after converting the separator.
/// Earlier conversions can change later properties on the same receiver.
#[test]
fn intercepted_elements() {
    check(
        r#"
        let log = "";
        const e = {toString() { log += "e"; data[2] = 3; return "a"; }};
        const data = [e,,0];
        const p = new Proxy(data, {
            get(t,k,r) { if (r !== p) throw 1; log += k; return t[k]; },
            has() { throw 2; }
        });
        Reflect.get = function() { throw 3; };
        const sep = {toString() { log += "b"; data.length = 1; return "/"; }};
        Array.prototype.join.call(p, sep) === "a//3" && log === "lengthb0e12";
        "#,
    );
}

/// A revoked proxy throws in the fallback. The method is looked up
/// before the intrinsic tag, even if the public methods are replaced.
#[test]
fn intercepted_join_method() {
    check(
        r#"
        const r = Proxy.revocable([], {get(t,k) {
            if (k === "join") { r.revoke(); return 0; }
            throw 1;
        }});
        let refused = false;
        try { Array.prototype.toString.call(r.proxy); } catch(e) {
            refused = e instanceof TypeError;
        }
        delete Object.prototype.toString;
        const p = new Proxy([], {get(t,k,receiver) {
            if (receiver !== p) throw 2;
            return k === Symbol.toStringTag ? "Guest" : null;
        }});
        refused && Array.prototype.toString.call(p) === "[object Guest]";
        "#,
    );
}

/// An inherited join method receives the same wrapper observed by its trap.
#[test]
fn intercepted_wrapper() {
    check(
        r#"
        const proto = new Proxy({}, {get(t,k,r) {
            if (k !== "join") throw 1;
            return function() { "use strict"; return this === r && this.valueOf() === true; };
        }});
        Object.setPrototypeOf(Boolean.prototype, proto);
        Array.prototype.toString.call(true);
        "#,
    );
}

/// A boxed receiver retains changes made by an inherited getter. Sparse
/// iteration visits an own undefined field and skips the next missing field.
#[test]
fn live_wrapper_fields() {
    check(
        r#"
        let box, seen = "";
        Boolean.prototype.length = 4;
        Object.defineProperty(Boolean.prototype, "0", { get() {
            "use strict";
            box = this;
            this[1] = undefined;
            this[3] = "z";
            return "x";
        }});
        const text = Array.prototype.join.call(true, "/");
        const first = box;
        Array.prototype.forEach.call(true, function(v, i, receiver) {
            if (receiver !== box || box === first) throw 1;
            if (i === 1 && v !== undefined) throw 2;
            seen += i;
        });
        text === "x///z" && seen === "013" && Object.hasOwn(first, "1");
        "#,
    );
}

/// Locale method lookup and invocation pass the original primitive receiver
/// to an inherited interceptor and the two ECMA-402 arguments to the method.
#[test]
fn intercepted_locale_method() {
    check(
        r#"
        const opts = {};
        const proto = new Proxy({}, {get(t,k,r) {
            if (k !== "toLocaleString" || r !== 7) throw 1;
            return function(l,o) {
                "use strict";
                if (this !== r || l !== "en" || o !== opts) throw 2;
                return "seven";
            };
        }});
        delete Number.prototype.toLocaleString;
        Object.setPrototypeOf(Number.prototype, proto);
        [7,null].toLocaleString("en",opts) === "seven," &&
            new Int8Array([7]).toLocaleString("en",opts) === "seven";
        "#,
    );
}

/// An abrupt Get stops traversal before the next index. Nested calls retain
/// the outer join's work values without retaining native call frames.
#[test]
fn abrupt_and_nested_elements() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                r#"
            const mark = {};
            let last = 0;
            function join(n) {
                const p = new Proxy([1,2], {get(t,k) {
                    if (k === "1") { ++last; return "x"; }
                    if (k !== "0") return t[k];
                    if (n === 1) throw mark;
                    try { return join(n-1); }
                    catch(e) { if (e === mark) return "a"; throw e; }
                }});
                return Array.prototype.join.call(p, "");
            }
            join(40).length === 40 && last === 39;
            "#,
            )
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Typed methods use intrinsic length even with a conflicting property.
/// Borrowed Array methods use that property but read the same live bytes.
#[test]
fn typed_length_and_indices() {
    check(
        "var a = new Uint8Array([7,8]); \
         Object.defineProperty(a, 'length', {value: 4}); Uint8Array.prototype[2]=9; \
         a.join('-') === '7-8' && Array.prototype.join.call(a, '-') === '7-8--' && \
         a.toString === Array.prototype.toString && a.toString() === '7,8'",
    );
    check(
        "BigInt.prototype.toString = function(){throw 17}; \
         var a = new BigUint64Array([-1n, 0n]); \
         a.join(2n) === '1844674407370955161520' && a.toString() === '18446744073709551615,0'",
    );
}

/// The typed locale method uses the internal length. Borrowing the Array
/// method reads public length once and includes trailing empty fields.
#[test]
fn borrowed_locale_length() {
    check(
        r#"
        const a = new Int8Array([1, 2]);
        let reads = 0;
        Object.defineProperty(a, "length", { get() { ++reads; return 4 }});
        a.toLocaleString() === "1,2" && reads === 0 &&
            Array.prototype.toLocaleString.call(a) === "1,2,," && reads === 1
        "#,
    );
}

/// Separator conversion can resize or detach a validated view. A second
/// invocation rejects the now-detached receiver before converting again.
#[test]
fn typed_separator_effects() {
    check(
        "var b = new ArrayBuffer(4, {maxByteLength: 8}), a = new Uint8Array(b); \
         a.set([1,2,3,4]); var n=0; \
         var first = a.join({toString:function(){b.resize(2);a[1]=7;return '-'}}); \
         var sep = {toString:function(){n++;b.transfer();return '*'}}; \
         var second = a.join(sep); \
         try { a.join(sep); false } catch(e) { \
            e instanceof TypeError && n === 1 && first === '1-7--' && second === '*' \
         }",
    );
    check(
        "var sep={toString:function(){throw 17}}, n=0; \
         try { Uint8Array.prototype.join.call([],sep); } catch(e) { if(e instanceof TypeError) n++; } \
         try { new Int32Array(0).join(sep); } catch(e) { if(e===17) n++; } n===2",
    );
}

/// Locale invocations receive each primitive, locales and options. Later
/// reads see earlier writes, and missing elements skip the locale call.
#[test]
fn typed_locale_effects() {
    check(
        "var a = new Int8Array([1,2,3]), opts={}, n=0; \
         Number.prototype.toLocaleString=function(lang,o){'use strict'; \
            if(o!==opts || lang!=='en' || typeof this!=='number') throw 42; \
            if (++n===1) a[1]=8; else a.buffer.transfer(); return this; \
         }; a.toLocaleString('en',opts)==='1,8,' && n===2",
    );
    check(
        "var a = new BigInt64Array([-2n,3n]); \
         BigInt.prototype.toLocaleString=function(){'use strict'; return this+1n}; \
         a.toLocaleString() === '-1,4'",
    );
}

/// A nested join retains its caller's work window. Reloading the same
/// bytecode under a restrictive frame limit still stops outside guest catch.
#[test]
fn nested_storage() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n=80;let p={toString:function(){return --n?[2,p].join(''):'x'}};\
                    try{[2,p].join('').length===81}catch(e){false}";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut limited = Policy::permissive();
            limited.set(
                jillclimb_interpreter::Resource::Frames,
                jillclimb_interpreter::Limit::Finite(8),
            );
            assert!(matches!(
                run(Realm::new(&Local, &limited).execute(&program)),
                Err(jillclimb_interpreter::ExecutionError::Fault(
                    jillclimb_interpreter::Fault::Exhausted(
                        jillclimb_interpreter::Resource::Frames
                    )
                ))
            ));
            assert_eq!(
                run(Realm::new(&Local, &Policy::permissive()).execute(&program)).unwrap(),
                Value::Boolean(true)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Each view samples its own length before a resize. Fixed out-of-bounds
/// views expose no indices and regrowth zeros the discarded range.
#[test]
fn resized_typed_elements() {
    let probe = r#"
        function probe(C) {
            let seed = 37;
            const big = C === BigInt64Array || C === BigUint64Array;
            for (let k = 0; k < 16; ++k) {
                seed = (seed * 41 + 29) % 1009;
                const n = seed % 6 + 1;
                const shrink = seed % n;
                const u = C.BYTES_PER_ELEMENT;
                const buf = new ArrayBuffer((1 + n) * u, {maxByteLength: (3 + n) * u});
                const fixed = (k & 1) !== 0;
                const generic = (k & 2) !== 0;
                const restore = (k & 4) !== 0;
                const v = fixed ? new C(buf, u, n) : new C(buf, u);
                for (let i = 0; i < n; ++i) v[i] = big ? BigInt(i + 1) : i + 1;
                let reads = 0;
                Object.defineProperty(v, "length", {get() { ++reads; return n + 1; }});
                const sep = { toString() {
                    buf.resize((shrink + 1) * u);
                    if (restore) buf.resize((1 + n) * u);
                    return "|";
                }};
                const value = generic ? Array.prototype.join.call(v, sep) : v.join(sep);
                let expected = "";
                for (let i = 0; i < n; ++i) {
                    if (i) expected += "|";
                    if (i < shrink && (restore || !fixed)) expected += i + 1;
                    if (i >= shrink && restore) expected += "0";
                }
                if (generic) expected += "|";
                if (value !== expected || reads !== (generic ? 1 : 0)) return false;
            }
            return true;
        }
    "#;
    for kind in [
        "Int8Array",
        "Uint8Array",
        "Uint8ClampedArray",
        "Int16Array",
        "Uint16Array",
        "Int32Array",
        "Uint32Array",
        "Float16Array",
        "Float32Array",
        "Float64Array",
        "BigInt64Array",
        "BigUint64Array",
    ] {
        check(&format!("{probe} probe({kind})"));
    }
}
