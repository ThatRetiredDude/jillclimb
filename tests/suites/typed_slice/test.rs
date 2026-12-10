//! Slicing and construction through public bytecode execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Limit, Policy, Pristine, Realm, Resource, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// The start and end conversions precede both getters. The new typed
/// array can have a different numeric element kind and extra elements.
#[test]
fn constructor_effects() {
    cases(&[
        "var a=new Int16Array([1, -9, 280, 0]), log='', owner={}; \
       var start={valueOf:function(){log+='a';return 1;}}; \
       var end={valueOf:function(){log+='b';return -1;}}; \
       Object.defineProperty(a, 'constructor',{get:function(){if(this===a)log+='c';return owner;}}); \
       Object.defineProperty(owner,Symbol.species,{get:function(){if(this===owner)log+='s'; \
           return function(n){if(n===2)log+='n';return new Uint8ClampedArray([5,6,7]);};}}); \
       var r=a.slice(start,end); log==='abcsn' && r.length===3 && r[0]===0 && r[1]===255 && r[2]===7",
        "var a=new BigInt64Array([1n,-1n]), owner={}; a.constructor=owner; \
       owner[Symbol.species]=BigUint64Array; var r=a.slice(-1); r[0]===18446744073709551615n",
        "var a=new Uint8Array([4,8]); var o={}; a.constructor=o; o[Symbol.species]=null; \
       var r=a.slice(); r.constructor===Uint8Array && r[1]===8 && r.buffer!==a.buffer",
    ]);
}

/// Custom constructors cannot substitute plain objects, incompatible
/// content types, invalid views, or a short copy.
#[test]
fn rejected_results() {
    cases(&[
        "var a=new Uint8Array([1,2]), n=0, o={}; a.constructor=o; \
        function check(f){o[Symbol.species]=f;try{a.slice();}catch(e){if(e instanceof TypeError)n++;}} \
        check(()=>a); check(function(){return {};}); check(BigInt64Array); \
        check(function(){return new Uint32Array(1);}); \
        check(function(){var b=new Uint8Array(2);b.buffer.transfer();return b;}); n===5",
        "var a=new Uint16Array(0), o={}, log=''; a.constructor=o; \
        Object.defineProperty(o,Symbol.species,{get:function(){throw 8;}}); \
        try{a.subarray({valueOf:function(){throw 4;}});}catch(e){log+=e;} \
        try{a.slice();}catch(e){log+=e;} log==='48'",
    ]);
}

/// Invalid receivers stop before argument coercion. Invalid bounds stop
/// before species lookup even when a conversion runs guest code.
#[test]
fn abrupt_bounds() {
    cases(&[r#"
        let log = '';
        const a = new Uint16Array(2);
        const proxy = new Proxy(a, {});
        Object.defineProperty(a, 'constructor', {get() { log += 'C'; throw 99; }});
        const start = {valueOf() { log += 'A'; return 0n; }};
        const end = {valueOf() { log += 'B'; return Symbol(); }};
        const read = Uint16Array.prototype.slice;
        function attempt(receiver, first, last) {
            try { read.call(receiver, first, last); }
            catch (e) {
                if (!(e instanceof TypeError)) throw e;
                log += 'T';
            }
        }
        attempt(null, start, end);
        attempt(proxy, start, end);
        attempt(a, start, end);
        attempt(a, 0, end);
        a.buffer.transfer();
        attempt(a, start, end);
        log === 'TTATBTT'
    "#]);
}

/// Every fuel cut during conversion of two primitive bounds parks execution. Only the fully funded call throws the guest `TypeError`.
#[test]
fn conversion_fuel() {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = run(compile(
            &Local,
            "const a = new Uint8Array(2); a.slice.bind(a, '1', 2n)",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let template = run(Pristine::new(&Local, &policy)).unwrap();
        let prepare = |limits: &Policy| {
            let realm = Realm::from_template(&Local, limits, &template);
            let Value::Object(method) = run(realm.execute(&setup)).unwrap() else {
                panic!("expected a bound slice method");
            };
            (realm, method)
        };
        let spent = |realm: &Realm<'_, Local>| {
            let checkpoint = realm.snapshot(&mut Output::new(Encoding::Varint)).unwrap();
            checkpoint.budget().used(Resource::Fuel)
        };
        let type_error = |realm: &Realm<'_, Local>, method| {
            let result = run(realm.call(method, Value::Undefined, &[]));
            let Err(ExecutionError::Exception(error)) = result else {
                panic!("invalid end returned {result:?}");
            };
            assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
        };
        let (live, method) = prepare(&policy);
        let before = spent(&live);
        type_error(&live, method);
        let after = spent(&live);
        assert!(after > before);
        let mut restricted = policy.clone();
        for limit in before..after {
            restricted.set(Resource::Fuel, Limit::Finite(limit));
            let (realm, method) = prepare(&restricted);
            let result = jillclimb_host::poll(realm.call(method, Value::Undefined, &[]));
            assert!(
                result.is_pending(),
                "fuel {limit}/{after} returned {result:?}"
            );
        }
        restricted.set(Resource::Fuel, Limit::Finite(after));
        let (realm, method) = prepare(&restricted);
        type_error(&realm, method);
    }
}

/// Resize in a custom constructor changes the readable range. Nonempty
/// copies revalidate the whole source after construction.
#[test]
fn current_bounds() {
    cases(&[
        "var b=new ArrayBuffer(4,{ maxByteLength: 8}), a=new Uint8Array(b); a[1]=5; \
        var o={}; a.constructor=o; o[Symbol.species]=function(n){if(n!==3)throw n;b.resize(2);return new Int8Array([2,7,8]);}; \
        var r=a.slice(1); r[0]===5 && r[1]===7 && r[2]===8",
        "var a=new Uint8Array(2), o={};a.constructor=o; \
        o[Symbol.species]=function(n){a.buffer.transfer();return new Int8Array(n);}; \
        try{a.slice();false}catch(e){e instanceof TypeError}",
        "var a=new Uint8Array(2), o={};a.constructor=o; \
        o[Symbol.species]=function(n){a.buffer.transfer();return new Int8Array(n);}; \
        a.slice(2).length===0",
        "var b=new ArrayBuffer(4,{ maxByteLength: 8}), a=new Uint8Array(b); a[1]=7; \
        var r=a.slice({valueOf:function(){b.resize(2);return 1;}}); \
        r.length===3 && r[0]===7 && r[2]===0",
    ]);
}

/// Slice uses the original count for species validation even after coercion
/// shrinks the source. A nested tracking view and the copy use fresh bounds.
#[test]
fn nested_view_after_resize() {
    cases(&[
        r#"
            const bytes = new ArrayBuffer(12, {maxByteLength: 16});
            const a = new Uint16Array(bytes, 2);
            let log = '', nested;
            a.constructor = {
                [Symbol.species]: function (first, offset) {
                    if (first === bytes) {
                        log += 'V' + offset + arguments.length;
                        return new Uint16Array(first, offset);
                    }
                    log += 'S' + first;
                    nested = a.subarray(-1);
                    nested[0] = 44;
                    return new Uint16Array([7, 8, 9]);
                }
            };
            const start = {valueOf() { log += 'A'; bytes.resize(8); return -3; }};
            const end = {valueOf() { log += 'B'; return -1; }};
            const copy = a.slice(start, end);
            bytes.resize(12);
            log === 'ABS2V62' && nested.buffer === bytes && nested.length === 3 &&
                a[2] === 44 && copy[0] === 44 && copy[1] === 8 && copy[2] === 9
        "#,
        r#"
            const bytes = new ArrayBuffer(6, {maxByteLength: 8});
            const a = new Int8Array(bytes), target = new Uint8Array([99]);
            let requested, rejected = false;
            a.constructor = {[Symbol.species]: function (n) {
                requested = n;
                return target;
            }};
            const start = {valueOf() { bytes.resize(2); return 1; }};
            try { a.slice(start, 4); } catch (e) { rejected = e instanceof TypeError; }
            rejected && requested === 3 && target[0] === 99
        "#,
    ]);
}

/// Shrinking below the captured start can leave no readable elements.
/// The constructed result retains its identity and contents.
#[test]
fn shrink_past_start() {
    cases(&[r#"
        const bytes = new ArrayBuffer(8, {maxByteLength: 10});
        const a = new Uint16Array(bytes);
        const target = new Uint16Array([71, 72]);
        let requested;
        a.constructor = {[Symbol.species]: function (n) {
            requested = n;
            bytes.resize(3);
            return target;
        }};
        const result = a.slice(2);
        requested === 2 && a.length === 1 && result === target &&
            target[0] === 71 && target[1] === 72
    "#]);
}

/// Equal element types preserve raw encodings. Each new read sees the
/// preceding write when a species returns overlapping storage.
#[test]
fn overlap_and_nan_bits() {
    cases(&[
        "var a=new Uint16Array([11,22,33,44]), o={};a.constructor=o; \
        o[Symbol.species]=function(n){return new Uint16Array(a.buffer,2,n);}; \
        var r=a.slice(0,3); a[1]===11 && r[1]===11 && a[3]===11",
        "var a=new Uint8Array([8,7,6,5]), o={};a.constructor=o; \
        o[Symbol.species]=function(n){return new Uint16Array(a.buffer,0,n);}; \
        var r=a.slice(0,2);r[0]===8 && r[1]===0",
        "var bits=new Uint32Array([0x7fa00007]);var r=new Float32Array(bits.buffer).slice(); \
        new Uint32Array(r.buffer)[0]===0x7fa00007",
    ]);
}

/// A tracking subarray with no end passes two arguments. An explicit
/// end or fixed source adds a third, without imposing a minimum length.
#[test]
fn subarray_arguments() {
    cases(&[
        "var b=new ArrayBuffer(10,{ maxByteLength: 20}), a=new Uint16Array(b,2), o={}, log=''; a.constructor=o; \
        o[Symbol.species]=function(buffer,offset,n){if(buffer===b && offset===4)log+=arguments.length; \
          if(n===3)log+='f';return new Int8Array(0);}; \
        a.subarray(1);a.subarray(1,4); log==='23f'",
        "var b=new ArrayBuffer(8,{ maxByteLength: 10}), a=new Int16Array(b,4,2), o={};a.constructor=o; \
        b.resize(2); o[Symbol.species]=function(buffer,offset,n){if(buffer!==b || offset!==4 || n!==0)throw 1;return new Uint8Array(1);}; \
        a.subarray(-1).length===1",
        "var a=new Uint8Array(2),b=a.buffer,o={}; a.constructor=o; \
        o[Symbol.species]=function(buffer,offset,n){if(buffer!==b || offset!==1 || n!==1)throw n;return new Uint8Array(0);}; \
        a.subarray({valueOf:function(){b.transfer();return 1;}}).length===0",
    ]);
}

/// A species can issue another slice before the outer constructor
/// returns. Each pending copy lives in the metered guest frame stack.
#[test]
fn nested_species() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&["var a=new Int8Array([7]), o={}, n=140; a.constructor=o; \
              o[Symbol.species]=function(k){if(!n)return new Int8Array(k);n--;return a.slice();}; \
              var b=a.slice();n===0 && b!==a && b[0]===7"]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Factories may choose either content type. Both species requests
/// require the source's content type, even for an empty range.
#[test]
fn factory_and_species_content() {
    cases(&[r#"
        const source = new Uint8Array([7]);
        const target = new BigInt64Array([29n]);
        let log = '';
        function make(n) {
            log += arguments.length === 1 ? n : 'V';
            return target;
        }
        source.constructor = {[Symbol.species]: make};
        const result = Uint8Array.from.call(make, [31n]);
        try { source.slice(0, 0); } catch (e) { if (e instanceof TypeError) log += 'T'; }
        try { source.subarray(); } catch (e) { if (e instanceof TypeError) log += 'T'; }
        log === '10TVT' && result === target && target[0] === 31n && source[0] === 7
    "#]);
}

/// A nested subarray can return a short view. The outer length request
/// must still reject it before any writes or element conversion.
#[test]
fn nested_result_requirements() {
    cases(&[r#"
        const source = new Int8Array([11, 22]);
        const target = new Uint16Array([71]);
        let log = '';
        function make(n) {
            if (arguments.length === 1) {
                if (source.subarray() !== target) throw 1;
                log += n;
            } else {
                log += 'V';
            }
            return target;
        }
        source.constructor = {[Symbol.species]: make};
        const item = {valueOf() { log += 'X'; return 3; }};
        try { source.slice(); } catch (e) { if (e instanceof TypeError) log += 'T'; }
        try { Int8Array.of.call(make, item, 4); } catch (e) { if (e instanceof TypeError) log += 'T'; }
        log === 'V2TV2T' && target[0] === 71
    "#]);
}

/// Constructor throws retain their identity. A returned fixed view is
/// rechecked after each resize, including an empty subarray request.
#[test]
fn resized_species_result() {
    cases(&[r#"
        const source = new Int8Array([11]);
        const bytes = new ArrayBuffer(4, {maxByteLength: 6});
        const target = new Uint16Array(bytes, 2, 1);
        let calls = 0, thrown = false, rejected = false;
        source.constructor = {[Symbol.species]: function () {
            calls++;
            if (calls === 1) { bytes.resize(2); throw target; }
            if (calls === 3) bytes.resize(4);
            return target;
        }};
        try { source.slice(); } catch (e) { thrown = e === target; }
        try { source.subarray(0, 0); } catch (e) { rejected = e instanceof TypeError; }
        const copy = source.slice();
        thrown && rejected && calls === 3 && copy === target && target[0] === 11
    "#]);
}

/// Intrinsic construction distinguishes an invalid offset from a
/// detached buffer. A successful copy survives the later transfer.
#[test]
fn intrinsic_after_coercion() {
    cases(&[r#"
        const bytes = new ArrayBuffer(6, {maxByteLength: 8});
        const source = new Uint16Array(bytes);
        source[0] = 47;
        let log = '';
        Object.defineProperty(source, 'constructor', {get() { log += 'C'; }});
        const start = {valueOf() { log += 'A'; bytes.resize(2); return 2; }};
        try { source.subarray(start); } catch (e) { if (e instanceof RangeError) log += 'R'; }
        const copy = source.slice();
        const end = {valueOf() { log += 'D'; bytes.transfer(); return 0; }};
        try { source.subarray(0, end); } catch (e) { if (e instanceof TypeError) log += 'T'; }
        log === 'ACRCDCT' && copy.length === 1 && copy[0] === 47 && source.length === 0
    "#]);
}
